//! FFI bindings for handing on and selling the fee shares of a data contract
//! on `IdentityWallet` (protocol version 16): transfer shares, offer them
//! for sale, withdraw the offer, and buy from another identity's offer.
//!
//! Thin: each function reads its C arguments, calls one of
//! `IdentityWallet::fee_share_transfer_with_external_signer`,
//! `fee_share_offer_with_external_signer`,
//! `fee_share_withdraw_offer_with_external_signer` and
//! `fee_share_purchase_with_external_signer` on the platform-wallet 8 MB
//! worker stack, and writes the state it returned back as JSON. rs-sdk, the
//! wallet and Platform decide everything else: the signing key, the number of
//! shares and the price a transition may name, whether the network runs
//! protocol version 16, and what a refusal is. No number is checked here: 0
//! shares, a price of 0 and a transfer to the sender are dpp's to refuse,
//! with its consensus error, before anything is signed.
//!
//! What a holding earned is claimed with the fee claim of the owner pot
//! (`platform_wallet_contract_fee_claim`), and the holdings and the offers
//! are read with rs-sdk-ffi's `dash_sdk_contract_get_fee_share_*`.
//!
//! # JSON
//!
//! Identifiers are base58 strings, a number of shares and an amount of
//! credits JSON integers, as the fee claim writes them. `settledIndex` is 128
//! bits wide and a decimal string. A holding, an offer or a balance the proof
//! shows absent is `null`. The names follow the wasm proof results
//! (`VerifiedContractFeeShareTransfer`, `VerifiedContractFeeShareOffer`,
//! `VerifiedContractFeeSharePurchase`).
//!
//! # What a result is
//!
//! Each write returns the state the proof shows for the keys the transition
//! names, at the block the proof is of. That is the affected state, not
//! evidence that the transition executed, and none of them names an amount a
//! purchase charged. A failure after a transition was signed leaves its
//! result open, and the result's payment class says so: the wallet reads no
//! balance to decide otherwise, and neither does a host.
//!
//! # Locks and threads
//!
//! Every export clones the wallet's identity handle under the wallet
//! registry's lock and runs the operation after releasing it, as the DPNS
//! marketplace exports do: an operation waits on the host's signer and on the
//! network. Every export refuses a call made from inside a Tokio runtime (a
//! wallet callback), where blocking would panic, and classes that refusal as
//! not sent.

use std::os::raw::c_char;
use std::ptr;

use dash_sdk::platform::transition::fee_shares::{
    ContractFeeShareOffer, ContractFeeShareOfferState, ContractFeeSharePurchaseState,
    ContractFeeShareTransferState,
};
use dpp::data_contract::config::fee_shares::ContractFeeShareHolding;
use dpp::platform_value::string_encoding::Encoding;
use dpp::prelude::Identifier;
use platform_wallet::broadcaster::SpvBroadcaster;
use platform_wallet::wallet::IdentityWallet;
use platform_wallet::{panicked_payment_class, PlatformWalletError};
use rs_sdk_ffi::{
    contract_fee_share_holding_json, contract_fee_share_offer_json, SignerHandle, VTableSigner,
};
use serde_json::{json, Value as JsonValue};

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::types::read_identifier;
use crate::wait_result::keep;
use crate::{unwrap_option_or_return, unwrap_result_or_return};
use rs_sdk_ffi::wait_result::{with_wait_result, WaitEvidence};

fn base58(id: &Identifier) -> String {
    id.to_string(Encoding::Base58)
}

/// A holding, `null` when the proof shows none: the object rs-sdk-ffi's fee
/// share reads write (`rs_sdk_ffi::contract_fee_share_holding_json`), so a
/// host decodes a holding with one type wherever it comes from.
fn holding_json(holding: Option<&ContractFeeShareHolding>) -> JsonValue {
    holding.map_or(JsonValue::Null, contract_fee_share_holding_json)
}

/// An offer, `null` when the proof shows none: the object rs-sdk-ffi's fee
/// share reads write (`rs_sdk_ffi::contract_fee_share_offer_json`).
fn offer_json(offer: Option<&ContractFeeShareOffer>) -> JsonValue {
    offer.map_or(JsonValue::Null, contract_fee_share_offer_json)
}

/// The state a transfer affects: the holdings of both identities and the
/// sender's offer.
pub(crate) fn fee_share_transfer_json(state: &ContractFeeShareTransferState) -> JsonValue {
    json!({
        "contractId": base58(&state.contract_id),
        "senderId": base58(&state.sender_id),
        "senderHolding": holding_json(state.sender_holding.as_ref()),
        "senderOffer": offer_json(state.sender_offer.as_ref()),
        "recipientId": base58(&state.recipient_id),
        "recipientHolding": holding_json(state.recipient_holding.as_ref()),
    })
}

/// The state the setting of an offer or its withdrawal affects: the seller's
/// offer.
pub(crate) fn fee_share_offer_json(state: &ContractFeeShareOfferState) -> JsonValue {
    json!({
        "contractId": base58(&state.contract_id),
        "sellerId": base58(&state.seller_id),
        "offer": offer_json(state.offer.as_ref()),
    })
}

/// The state a purchase affects: the holdings and the balances of the buyer
/// and of the seller, and the seller's offer. It names no amount charged.
pub(crate) fn fee_share_purchase_json(state: &ContractFeeSharePurchaseState) -> JsonValue {
    json!({
        "contractId": base58(&state.contract_id),
        "buyerId": base58(&state.buyer_id),
        "buyerHolding": holding_json(state.buyer_holding.as_ref()),
        "buyerBalance": state.buyer_balance,
        "sellerId": base58(&state.seller_id),
        "sellerHolding": holding_json(state.seller_holding.as_ref()),
        "sellerOffer": offer_json(state.seller_offer.as_ref()),
        "sellerBalance": state.seller_balance,
    })
}

/// What a host should know after a write of fee shares panicked: the panic
/// can strike after the transition was broadcast, so whether it took effect
/// is unknown. Reading the holding and the offer again shows the state they
/// are in, not whether this transition executed: another transition can have
/// left the same state.
const WRITE_PANIC_GUIDANCE: &str = "The fee share transition may or may not have been broadcast. \
     Do not send it again by itself: the holding and the offer read again show their state, not \
     whether this transition executed.";

/// What a host should know after a purchase panicked: the buyer may have
/// paid.
const PURCHASE_PANIC_GUIDANCE: &str = "The purchase may or may not have been broadcast, and the \
     buyer may have paid. Do not send it again by itself: the holding and the balance read again \
     show their state, not whether this purchase executed.";

/// Which of the two `setPrice` operations an export asked for. The export
/// names it, so no value of an argument selects the operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OfferAction {
    /// Offer `shares` at `price_per_share` credits each, in place of the
    /// offer the seller has.
    Set { shares: u32, price_per_share: u64 },
    /// Withdraw the offer the seller has.
    Withdraw,
}

/// The identity wallet behind `wallet_handle`, cloned under the wallet
/// registry's lock, which is released before this returns. A write waits on
/// the host's signer and on the network; held across that wait, the registry
/// lock would stall every wallet's creation and removal, and a signer
/// callback that tears a wallet down would wait on the write it is called
/// from.
fn identity_wallet_of(wallet_handle: Handle) -> Option<IdentityWallet<SpvBroadcaster>> {
    PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.identity().clone())
}

/// Refuses `operation` when the calling thread is inside a Tokio runtime, as
/// it is in a callback the wallet invokes: blocking there would panic, which
/// aborts the host on the iOS profiles and elsewhere would be classed as a
/// transition that may have been sent. Checked before the wallet is asked,
/// so the refusal is classed as not sent.
fn not_on_runtime(operation: &str) -> Result<(), PlatformWalletFFIResult> {
    ensure_not_on_runtime(operation).map_err(PlatformWalletFFIResult::refused_before_submission)
}

/// Write the state of a transition that was sent to `*out_json`, handing its
/// ownership to the caller: a failure to write it is a handback failure.
///
/// # Safety
/// `out_json` must be a valid, writable pointer.
unsafe fn write_paid_json(
    json: JsonValue,
    out_json: *mut *mut c_char,
) -> Result<(), PlatformWalletFFIResult> {
    *out_json = paid_output_c_string(
        json.to_string(),
        "the fee share state JSON contained an interior NUL",
    )?;
    Ok(())
}

/// Hand `shares` of the fee shares `sender_identity_id` holds of
/// `contract_id` to `recipient_identity_id`, signed by the sender, an
/// identity this wallet holds, via the external `signer_handle`.
///
/// Goes through `IdentityWallet::fee_share_transfer_with_external_signer`:
/// the wallet signs with a CRITICAL authentication or transfer key of the
/// sender that the signer holds, broadcasts and waits for the proved state.
/// The sender keeps what the shares earned until now.
///
/// On success writes to `*out_json` the state the proof shows:
/// `{"contractId", "senderId", "senderHolding": {"shares", "settledIndex",
/// "unclaimed"} | null, "senderOffer": {"shares", "pricePerShare"} | null,
/// "recipientId", "recipientHolding": {...} | null}`. It is the affected
/// state at the proof's block, not evidence that the transfer executed.
/// Release it with `platform_wallet_string_free`. On any error `*out_json`
/// is left null.
///
/// # Errors
/// - `ErrorIdentityNotFound` when the wallet holds no signing identity
///   `sender_identity_id`;
/// - a refusal before anything is signed (dpp's rules, a contract that does
///   not exist, a network below protocol version 16, no usable key) is
///   classed as not sent;
/// - a refusal by Platform carries its `consensus_code`: more shares than
///   the sender holds (41127) or than its release rule has freed (41129), a
///   recipient that is no identity (40216), a contract that declares no fee
///   shares (41126) or is locked (41128);
/// - `ErrorTransactionBroadcastUnconfirmed` for a panic inside, where panics
///   unwind: the transfer may or may not have been broadcast.
///
/// # Safety
/// - `sender_identity_id`, `contract_id` and `recipient_identity_id` must
///   each point to 32 readable bytes.
/// - `signer_handle` must be a live signer, which the caller keeps owning.
/// - `out_json` must be a valid, writable pointer.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_contract_fee_share_transfer(
    wallet_handle: Handle,
    sender_identity_id: *const u8,
    contract_id: *const u8,
    recipient_identity_id: *const u8,
    shares: u32,
    signer_handle: *mut SignerHandle,
    out_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    // `block_on_worker` re-raises a worker's panic here, inside the
    // `extern "C"` frame, where it would abort the host.
    catch_panic_to_code(
        "platform_wallet_contract_fee_share_transfer",
        PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed,
        // The write may be broadcast before the panic: maybe sent, never retried.
        Some(panicked_payment_class()),
        WRITE_PANIC_GUIDANCE,
        || unsafe {
            fee_share_transfer_inner(
                wallet_handle,
                sender_identity_id,
                contract_id,
                recipient_identity_id,
                shares,
                signer_handle,
                out_json,
                &mut WaitEvidence::discard(),
            )
        },
    )
}

/// [`platform_wallet_contract_fee_share_transfer`]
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
pub unsafe extern "C" fn platform_wallet_contract_fee_share_transfer_with_wait_result(
    wallet_handle: Handle,
    sender_identity_id: *const u8,
    contract_id: *const u8,
    recipient_identity_id: *const u8,
    shares: u32,
    signer_handle: *mut SignerHandle,
    out_json: *mut *mut c_char,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    with_wait_result(wait_result_json_out, |evidence| {
        // `block_on_worker` re-raises a worker's panic here, inside the
        // `extern "C"` frame, where it would abort the host.
        catch_panic_to_code(
            "platform_wallet_contract_fee_share_transfer",
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed,
            // The write may be broadcast before the panic: maybe sent, never retried.
            Some(panicked_payment_class()),
            WRITE_PANIC_GUIDANCE,
            || unsafe {
                fee_share_transfer_inner(
                    wallet_handle,
                    sender_identity_id,
                    contract_id,
                    recipient_identity_id,
                    shares,
                    signer_handle,
                    out_json,
                    evidence,
                )
            },
        )
    })
}

/// The body of [`platform_wallet_contract_fee_share_transfer`], run inside
/// its panic guard.
///
/// # Safety
/// As [`platform_wallet_contract_fee_share_transfer`].
#[allow(clippy::too_many_arguments)]
unsafe fn fee_share_transfer_inner(
    wallet_handle: Handle,
    sender_identity_id: *const u8,
    contract_id: *const u8,
    recipient_identity_id: *const u8,
    shares: u32,
    signer_handle: *mut SignerHandle,
    out_json: *mut *mut c_char,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    // The out slot is checked and nulled before anything else can return,
    // so every error leaves it null.
    check_ptr!(out_json);
    *out_json = ptr::null_mut();
    check_ptr!(signer_handle);
    check_ptr!(sender_identity_id);
    check_ptr!(contract_id);
    check_ptr!(recipient_identity_id);

    let sender_id = unwrap_result_or_return!(read_identifier(sender_identity_id));
    let contract_id = unwrap_result_or_return!(read_identifier(contract_id));
    let recipient_id = unwrap_result_or_return!(read_identifier(recipient_identity_id));
    let signer_addr = signer_handle as usize;
    unwrap_result_or_return!(not_on_runtime("fee share transfer"));

    let found = identity_wallet_of(wallet_handle);
    let identity_wallet = unwrap_option_or_return!(found);
    let result = block_on_worker(async move {
        let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
        let state = identity_wallet
            .fee_share_transfer_with_external_signer(
                sender_id,
                contract_id,
                recipient_id,
                shares,
                signer,
            )
            .await?;
        Ok::<_, PlatformWalletError>(state.map(|state| fee_share_transfer_json(&state)))
    });
    let json = keep(evidence, unwrap_result_or_return!(result));

    unwrap_result_or_return!(write_paid_json(json, out_json));
    PlatformWalletFFIResult::ok()
}

/// Offer `shares` of the fee shares `seller_identity_id` holds of
/// `contract_id` for sale at `price_per_share` credits each, in place of the
/// offer it has, signed by the seller, an identity this wallet holds, via the
/// external `signer_handle`.
///
/// Goes through `IdentityWallet::fee_share_offer_with_external_signer`: the
/// wallet signs with a CRITICAL authentication key of the seller that the
/// signer holds. The offered shares stay in the seller's holding and keep
/// earning.
///
/// On success writes to `*out_json` the state the proof shows:
/// `{"contractId", "sellerId", "offer": {"shares", "pricePerShare"} | null}`.
/// It is the affected state at the proof's block, not evidence that the offer
/// was set. Release it with `platform_wallet_string_free`. On any error
/// `*out_json` is left null.
///
/// # Errors
/// As [`platform_wallet_contract_fee_share_transfer`], with dpp refusing no
/// shares (10907) and no price (10909), and Platform more shares than the
/// seller holds (41127) or has free (41129).
///
/// # Safety
/// - `seller_identity_id` and `contract_id` must each point to 32 readable
///   bytes.
/// - `signer_handle` must be a live signer, which the caller keeps owning.
/// - `out_json` must be a valid, writable pointer.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_contract_fee_share_offer(
    wallet_handle: Handle,
    seller_identity_id: *const u8,
    contract_id: *const u8,
    shares: u32,
    price_per_share: u64,
    signer_handle: *mut SignerHandle,
    out_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    // `block_on_worker` re-raises a worker's panic here, inside the
    // `extern "C"` frame, where it would abort the host.
    catch_panic_to_code(
        "platform_wallet_contract_fee_share_offer",
        PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed,
        // The write may be broadcast before the panic: maybe sent, never retried.
        Some(panicked_payment_class()),
        WRITE_PANIC_GUIDANCE,
        || unsafe {
            fee_share_offer_inner(
                wallet_handle,
                seller_identity_id,
                contract_id,
                OfferAction::Set {
                    shares,
                    price_per_share,
                },
                signer_handle,
                out_json,
                &mut WaitEvidence::discard(),
            )
        },
    )
}

/// [`platform_wallet_contract_fee_share_offer`]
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
pub unsafe extern "C" fn platform_wallet_contract_fee_share_offer_with_wait_result(
    wallet_handle: Handle,
    seller_identity_id: *const u8,
    contract_id: *const u8,
    shares: u32,
    price_per_share: u64,
    signer_handle: *mut SignerHandle,
    out_json: *mut *mut c_char,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    with_wait_result(wait_result_json_out, |evidence| {
        // `block_on_worker` re-raises a worker's panic here, inside the
        // `extern "C"` frame, where it would abort the host.
        catch_panic_to_code(
            "platform_wallet_contract_fee_share_offer",
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed,
            // The write may be broadcast before the panic: maybe sent, never retried.
            Some(panicked_payment_class()),
            WRITE_PANIC_GUIDANCE,
            || unsafe {
                fee_share_offer_inner(
                    wallet_handle,
                    seller_identity_id,
                    contract_id,
                    OfferAction::Set {
                        shares,
                        price_per_share,
                    },
                    signer_handle,
                    out_json,
                    evidence,
                )
            },
        )
    })
}

/// Withdraw the offer `seller_identity_id` has of the fee shares of
/// `contract_id`, signed by the seller, an identity this wallet holds, via
/// the external `signer_handle`, through
/// `IdentityWallet::fee_share_withdraw_offer_with_external_signer`.
///
/// On success writes to `*out_json` the state the proof shows:
/// `{"contractId", "sellerId", "offer": {"shares", "pricePerShare"} | null}`,
/// whose `offer` is `null` once the withdrawal executed. Release it with
/// `platform_wallet_string_free`. On any error `*out_json` is left null.
///
/// # Errors
/// As [`platform_wallet_contract_fee_share_transfer`], with Platform
/// refusing the withdrawal of an offer the seller does not have (41130).
///
/// # Safety
/// - `seller_identity_id` and `contract_id` must each point to 32 readable
///   bytes.
/// - `signer_handle` must be a live signer, which the caller keeps owning.
/// - `out_json` must be a valid, writable pointer.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_contract_fee_share_withdraw_offer(
    wallet_handle: Handle,
    seller_identity_id: *const u8,
    contract_id: *const u8,
    signer_handle: *mut SignerHandle,
    out_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    // `block_on_worker` re-raises a worker's panic here, inside the
    // `extern "C"` frame, where it would abort the host.
    catch_panic_to_code(
        "platform_wallet_contract_fee_share_withdraw_offer",
        PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed,
        // The write may be broadcast before the panic: maybe sent, never retried.
        Some(panicked_payment_class()),
        WRITE_PANIC_GUIDANCE,
        || unsafe {
            fee_share_offer_inner(
                wallet_handle,
                seller_identity_id,
                contract_id,
                OfferAction::Withdraw,
                signer_handle,
                out_json,
                &mut WaitEvidence::discard(),
            )
        },
    )
}

/// [`platform_wallet_contract_fee_share_withdraw_offer`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_contract_fee_share_withdraw_offer_with_wait_result(
    wallet_handle: Handle,
    seller_identity_id: *const u8,
    contract_id: *const u8,
    signer_handle: *mut SignerHandle,
    out_json: *mut *mut c_char,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    with_wait_result(wait_result_json_out, |evidence| {
        // `block_on_worker` re-raises a worker's panic here, inside the
        // `extern "C"` frame, where it would abort the host.
        catch_panic_to_code(
            "platform_wallet_contract_fee_share_withdraw_offer",
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed,
            // The write may be broadcast before the panic: maybe sent, never retried.
            Some(panicked_payment_class()),
            WRITE_PANIC_GUIDANCE,
            || unsafe {
                fee_share_offer_inner(
                    wallet_handle,
                    seller_identity_id,
                    contract_id,
                    OfferAction::Withdraw,
                    signer_handle,
                    out_json,
                    evidence,
                )
            },
        )
    })
}

/// The body of [`platform_wallet_contract_fee_share_offer`]
/// ([`OfferAction::Set`]) and of
/// [`platform_wallet_contract_fee_share_withdraw_offer`]
/// ([`OfferAction::Withdraw`]), run inside their panic guards. Which wallet
/// operation runs follows from the action the export names, never from a
/// number.
///
/// # Safety
/// As [`platform_wallet_contract_fee_share_offer`].
unsafe fn fee_share_offer_inner(
    wallet_handle: Handle,
    seller_identity_id: *const u8,
    contract_id: *const u8,
    action: OfferAction,
    signer_handle: *mut SignerHandle,
    out_json: *mut *mut c_char,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out_json);
    *out_json = ptr::null_mut();
    check_ptr!(signer_handle);
    check_ptr!(seller_identity_id);
    check_ptr!(contract_id);

    let seller_id = unwrap_result_or_return!(read_identifier(seller_identity_id));
    let contract_id = unwrap_result_or_return!(read_identifier(contract_id));
    let signer_addr = signer_handle as usize;
    unwrap_result_or_return!(not_on_runtime(match action {
        OfferAction::Set { .. } => "fee share offer",
        OfferAction::Withdraw => "fee share offer withdrawal",
    }));

    let found = identity_wallet_of(wallet_handle);
    let identity_wallet = unwrap_option_or_return!(found);
    let result = block_on_worker(async move {
        let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
        let state = match action {
            OfferAction::Set {
                shares,
                price_per_share,
            } => {
                identity_wallet
                    .fee_share_offer_with_external_signer(
                        seller_id,
                        contract_id,
                        shares,
                        price_per_share,
                        signer,
                    )
                    .await?
            }
            OfferAction::Withdraw => {
                identity_wallet
                    .fee_share_withdraw_offer_with_external_signer(seller_id, contract_id, signer)
                    .await?
            }
        };
        Ok::<_, PlatformWalletError>(state.map(|state| fee_share_offer_json(&state)))
    });
    let json = keep(evidence, unwrap_result_or_return!(result));

    unwrap_result_or_return!(write_paid_json(json, out_json));
    PlatformWalletFFIResult::ok()
}

/// Buy `shares` of the fee shares `seller_identity_id` offers of
/// `contract_id`, for `buyer_identity_id`, an identity this wallet holds, and
/// for at most `total_agreed_price` credits in all, signed via the external
/// `signer_handle`.
///
/// Goes through `IdentityWallet::fee_share_purchase_with_external_signer`:
/// the wallet signs with a CRITICAL authentication key of the buyer that the
/// signer holds.
///
/// `total_agreed_price` is the caller's own limit, passed on as it is:
/// nothing here, in the wallet or in rs-sdk reads the offer to fill it in.
/// Platform charges the seller's price when that comes to less, and refuses
/// the purchase when it comes to more.
///
/// On success writes to `*out_json` the state the proof shows:
/// `{"contractId", "buyerId", "buyerHolding": {"shares", "settledIndex",
/// "unclaimed"} | null, "buyerBalance", "sellerId", "sellerHolding": {...} |
/// null, "sellerOffer": {"shares", "pricePerShare"} | null, "sellerBalance":
/// credits | null}`. It is the affected state at the proof's block, not
/// evidence that the purchase executed, and it does not say what was charged.
/// Release it with `platform_wallet_string_free`. On any error `*out_json` is
/// left null.
///
/// # Errors
/// As [`platform_wallet_contract_fee_share_transfer`], with dpp refusing no
/// shares (10907), a purchase from the buyer itself (10911) and a total below
/// one credit a share (10910), and Platform a seller without an offer
/// (41130), an offer of fewer shares (41131), a price above the total agreed
/// (41132) and a balance that does not cover the price (40210). A failure
/// after the purchase was signed leaves it open whether the buyer paid: the
/// result's `payment_delivery` says so, and the host sends no second
/// purchase by itself. The buyer's holding and balance read again show the
/// state they are in, not whether this purchase executed.
///
/// # Safety
/// - `buyer_identity_id`, `contract_id` and `seller_identity_id` must each
///   point to 32 readable bytes.
/// - `signer_handle` must be a live signer, which the caller keeps owning.
/// - `out_json` must be a valid, writable pointer.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_contract_fee_share_purchase(
    wallet_handle: Handle,
    buyer_identity_id: *const u8,
    contract_id: *const u8,
    seller_identity_id: *const u8,
    shares: u32,
    total_agreed_price: u64,
    signer_handle: *mut SignerHandle,
    out_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    // `block_on_worker` re-raises a worker's panic here, inside the
    // `extern "C"` frame, where it would abort the host.
    catch_panic_to_code(
        "platform_wallet_contract_fee_share_purchase",
        PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed,
        // The purchase may be broadcast before the panic: maybe sent, never retried.
        Some(panicked_payment_class()),
        PURCHASE_PANIC_GUIDANCE,
        || unsafe {
            fee_share_purchase_inner(
                wallet_handle,
                buyer_identity_id,
                contract_id,
                seller_identity_id,
                shares,
                total_agreed_price,
                signer_handle,
                out_json,
                &mut WaitEvidence::discard(),
            )
        },
    )
}

/// [`platform_wallet_contract_fee_share_purchase`]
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
pub unsafe extern "C" fn platform_wallet_contract_fee_share_purchase_with_wait_result(
    wallet_handle: Handle,
    buyer_identity_id: *const u8,
    contract_id: *const u8,
    seller_identity_id: *const u8,
    shares: u32,
    total_agreed_price: u64,
    signer_handle: *mut SignerHandle,
    out_json: *mut *mut c_char,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    with_wait_result(wait_result_json_out, |evidence| {
        // `block_on_worker` re-raises a worker's panic here, inside the
        // `extern "C"` frame, where it would abort the host.
        catch_panic_to_code(
            "platform_wallet_contract_fee_share_purchase",
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed,
            // The purchase may be broadcast before the panic: maybe sent, never retried.
            Some(panicked_payment_class()),
            PURCHASE_PANIC_GUIDANCE,
            || unsafe {
                fee_share_purchase_inner(
                    wallet_handle,
                    buyer_identity_id,
                    contract_id,
                    seller_identity_id,
                    shares,
                    total_agreed_price,
                    signer_handle,
                    out_json,
                    evidence,
                )
            },
        )
    })
}

/// The body of [`platform_wallet_contract_fee_share_purchase`], run inside
/// its panic guard.
///
/// # Safety
/// As [`platform_wallet_contract_fee_share_purchase`].
#[allow(clippy::too_many_arguments)]
unsafe fn fee_share_purchase_inner(
    wallet_handle: Handle,
    buyer_identity_id: *const u8,
    contract_id: *const u8,
    seller_identity_id: *const u8,
    shares: u32,
    total_agreed_price: u64,
    signer_handle: *mut SignerHandle,
    out_json: *mut *mut c_char,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out_json);
    *out_json = ptr::null_mut();
    check_ptr!(signer_handle);
    check_ptr!(buyer_identity_id);
    check_ptr!(contract_id);
    check_ptr!(seller_identity_id);

    let buyer_id = unwrap_result_or_return!(read_identifier(buyer_identity_id));
    let contract_id = unwrap_result_or_return!(read_identifier(contract_id));
    let seller_id = unwrap_result_or_return!(read_identifier(seller_identity_id));
    let signer_addr = signer_handle as usize;
    unwrap_result_or_return!(not_on_runtime("fee share purchase"));

    let found = identity_wallet_of(wallet_handle);
    let identity_wallet = unwrap_option_or_return!(found);
    let result = block_on_worker(async move {
        let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
        let state = identity_wallet
            .fee_share_purchase_with_external_signer(
                buyer_id,
                contract_id,
                seller_id,
                shares,
                total_agreed_price,
                signer,
            )
            .await?;
        Ok::<_, PlatformWalletError>(state.map(|state| fee_share_purchase_json(&state)))
    });
    let json = keep(evidence, unwrap_result_or_return!(result));

    unwrap_result_or_return!(write_paid_json(json, out_json));
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dash_sdk::error::StateTransitionBroadcastError;
    use dpp::consensus::state::contract_moderation::FeeSharePurchasePriceTooLowError;
    use dpp::consensus::ConsensusError;

    fn id(byte: u8) -> Identifier {
        Identifier::from([byte; 32])
    }

    fn holding(shares: u32) -> ContractFeeShareHolding {
        ContractFeeShareHolding {
            shares,
            settled_index: u128::from(u64::MAX) + 1,
            unclaimed: 7_200_000,
        }
    }

    /// The transfer of the book's example: both holdings settled at one index, and no offer.
    /// What the proof shows absent is `null`, so a host tells it from a key it does not know.
    #[test]
    fn should_write_the_state_a_transfer_affects() {
        let state = ContractFeeShareTransferState {
            contract_id: id(1),
            sender_id: id(2),
            sender_holding: Some(holding(500_000)),
            sender_offer: Some(ContractFeeShareOffer {
                shares: 100_000,
                price_per_share: u64::MAX,
            }),
            recipient_id: id(3),
            recipient_holding: None,
        };
        assert_eq!(
            fee_share_transfer_json(&state),
            json!({
                "contractId": base58(&id(1)),
                "senderId": base58(&id(2)),
                "senderHolding": {
                    "shares": 500_000,
                    "settledIndex": "18446744073709551616",
                    "unclaimed": 7_200_000,
                },
                "senderOffer": {"shares": 100_000, "pricePerShare": u64::MAX},
                "recipientId": base58(&id(3)),
                "recipientHolding": null,
            })
        );
    }

    #[test]
    fn should_write_the_offer_a_set_price_leaves_and_null_once_it_is_withdrawn() {
        let offered = ContractFeeShareOfferState {
            contract_id: id(1),
            seller_id: id(2),
            offer: Some(ContractFeeShareOffer {
                shares: 200_000,
                price_per_share: 1_000,
            }),
        };
        assert_eq!(
            fee_share_offer_json(&offered),
            json!({
                "contractId": base58(&id(1)),
                "sellerId": base58(&id(2)),
                "offer": {"shares": 200_000, "pricePerShare": 1_000},
            })
        );
        let withdrawn = fee_share_offer_json(&ContractFeeShareOfferState {
            offer: None,
            ..offered
        });
        assert_eq!(withdrawn["offer"], JsonValue::Null);
    }

    /// A purchase's state names the balances and no amount charged. The seller's balance is
    /// `null` when the proof shows none.
    #[test]
    fn should_write_the_state_a_purchase_affects_without_an_amount_charged() {
        let state = ContractFeeSharePurchaseState {
            contract_id: id(1),
            buyer_id: id(2),
            buyer_holding: Some(holding(50_000)),
            buyer_balance: u64::MAX,
            seller_id: id(3),
            seller_holding: Some(holding(550_000)),
            seller_offer: Some(ContractFeeShareOffer {
                shares: 150_000,
                price_per_share: 1_000,
            }),
            seller_balance: Some(50_000_000),
        };
        let json = fee_share_purchase_json(&state);
        assert_eq!(
            json,
            json!({
                "contractId": base58(&id(1)),
                "buyerId": base58(&id(2)),
                "buyerHolding": {
                    "shares": 50_000,
                    "settledIndex": "18446744073709551616",
                    "unclaimed": 7_200_000,
                },
                "buyerBalance": u64::MAX,
                "sellerId": base58(&id(3)),
                "sellerHolding": {
                    "shares": 550_000,
                    "settledIndex": "18446744073709551616",
                    "unclaimed": 7_200_000,
                },
                "sellerOffer": {"shares": 150_000, "pricePerShare": 1_000},
                "sellerBalance": 50_000_000,
            })
        );
        for absent in ["charged", "price", "paid"] {
            assert!(json.get(absent).is_none());
        }

        let json = fee_share_purchase_json(&ContractFeeSharePurchaseState {
            buyer_holding: None,
            seller_holding: None,
            seller_offer: None,
            seller_balance: None,
            ..state
        });
        for absent in [
            "buyerHolding",
            "sellerHolding",
            "sellerOffer",
            "sellerBalance",
        ] {
            assert_eq!(json[absent], JsonValue::Null, "{absent}");
        }
    }

    /// Every pointer is checked before the wallet is looked up, and the JSON out-param is left
    /// null on the way out. No number is checked: handle 0 is no wallet, so a call whose
    /// pointers are sound ends with the wallet not found, whatever its shares and price are.
    #[test]
    fn should_refuse_null_pointers_before_the_wallet_is_looked_up_and_no_number() {
        let id = [0u8; 32];
        // A dangling but non-null signer: every call below returns before the signer is read.
        let signer = ptr::NonNull::<SignerHandle>::dangling().as_ptr();
        let (id, null) = (id.as_ptr(), ptr::null::<u8>());
        unsafe {
            for (first, contract, second, signer) in [
                (null, id, id, signer),
                (id, null, id, signer),
                (id, id, null, signer),
                (id, id, id, ptr::null_mut()),
            ] {
                // A stale, non-null value each call must overwrite; never read.
                let mut out: *mut c_char = ptr::NonNull::<c_char>::dangling().as_ptr();
                let transfer = platform_wallet_contract_fee_share_transfer(
                    0, first, contract, second, 1, signer, &mut out,
                );
                assert_eq!(transfer.code, PlatformWalletFFIResultCode::ErrorNullPointer);
                assert!(out.is_null());

                let mut out: *mut c_char = ptr::NonNull::<c_char>::dangling().as_ptr();
                let purchase = platform_wallet_contract_fee_share_purchase(
                    0, first, contract, second, 1, 1, signer, &mut out,
                );
                assert_eq!(purchase.code, PlatformWalletFFIResultCode::ErrorNullPointer);
                assert!(out.is_null());
            }
            for (seller, contract, signer) in [
                (null, id, signer),
                (id, null, signer),
                (id, id, ptr::null_mut()),
            ] {
                let mut out: *mut c_char = ptr::NonNull::<c_char>::dangling().as_ptr();
                let offer = platform_wallet_contract_fee_share_offer(
                    0, seller, contract, 1, 1, signer, &mut out,
                );
                assert_eq!(offer.code, PlatformWalletFFIResultCode::ErrorNullPointer);
                assert!(out.is_null());

                let mut out: *mut c_char = ptr::NonNull::<c_char>::dangling().as_ptr();
                let withdrawal = platform_wallet_contract_fee_share_withdraw_offer(
                    0, seller, contract, signer, &mut out,
                );
                assert_eq!(
                    withdrawal.code,
                    PlatformWalletFFIResultCode::ErrorNullPointer
                );
                assert!(out.is_null());
            }
            for result in [
                platform_wallet_contract_fee_share_transfer(
                    0,
                    id,
                    id,
                    id,
                    1,
                    signer,
                    ptr::null_mut(),
                ),
                platform_wallet_contract_fee_share_offer(0, id, id, 1, 1, signer, ptr::null_mut()),
                platform_wallet_contract_fee_share_withdraw_offer(
                    0,
                    id,
                    id,
                    signer,
                    ptr::null_mut(),
                ),
                platform_wallet_contract_fee_share_purchase(
                    0,
                    id,
                    id,
                    id,
                    1,
                    1,
                    signer,
                    ptr::null_mut(),
                ),
            ] {
                assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
            }

            // Numbers dpp refuses are not refused here: the call gets as far as the wallet
            // lookup, which finds no wallet under handle 0.
            let mut out: *mut c_char = ptr::null_mut();
            for result in [
                platform_wallet_contract_fee_share_transfer(0, id, id, id, 0, signer, &mut out),
                platform_wallet_contract_fee_share_offer(0, id, id, 0, 0, signer, &mut out),
                platform_wallet_contract_fee_share_offer(
                    0,
                    id,
                    id,
                    u32::MAX,
                    u64::MAX,
                    signer,
                    &mut out,
                ),
                platform_wallet_contract_fee_share_purchase(0, id, id, id, 0, 0, signer, &mut out),
            ] {
                assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);
                assert!(out.is_null());
            }
        }
    }

    /// A write called from inside a Tokio runtime, as from a wallet callback, is refused
    /// before the wallet is asked, and the refusal says nothing was sent. Without the check
    /// the call would panic when it blocks, and a panic is classed as maybe sent.
    #[test]
    fn should_refuse_a_write_from_inside_a_runtime_as_not_sent() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        let _inside = runtime.enter();
        let id = [0u8; 32];
        let id = id.as_ptr();
        let signer = ptr::NonNull::<SignerHandle>::dangling().as_ptr();
        // A stale, non-null value each call must overwrite; never read.
        let stale = || ptr::NonNull::<c_char>::dangling().as_ptr();
        let (mut a, mut b, mut c, mut d) = (stale(), stale(), stale(), stale());
        let results = unsafe {
            [
                platform_wallet_contract_fee_share_transfer(0, id, id, id, 1, signer, &mut a),
                platform_wallet_contract_fee_share_offer(0, id, id, 1, 1, signer, &mut b),
                platform_wallet_contract_fee_share_withdraw_offer(0, id, id, signer, &mut c),
                platform_wallet_contract_fee_share_purchase(0, id, id, id, 1, 1, signer, &mut d),
            ]
        };
        for result in results {
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorWalletOperation
            );
            assert_eq!(
                result.payment_delivery,
                PlatformWalletFFIPaymentDelivery::NotSent
            );
            assert!(!result.retryable);
        }
        for out in [a, b, c, d] {
            assert!(out.is_null());
        }
    }

    /// The guidance a host may show is plain text: one space between words.
    #[test]
    fn should_word_the_panic_guidance_without_runs_of_spaces() {
        for guidance in [WRITE_PANIC_GUIDANCE, PURCHASE_PANIC_GUIDANCE] {
            assert!(!guidance.contains("  "), "{guidance:?}");
            assert!(guidance.contains("Do not send it again by itself"));
        }
    }

    /// A holding and an offer a write proves are written by the reads' own writers.
    #[test]
    fn should_write_a_holding_and_an_offer_as_the_reads_write_them() {
        let held = holding(7);
        let offer = ContractFeeShareOffer {
            shares: 3,
            price_per_share: u64::MAX,
        };
        assert_eq!(
            holding_json(Some(&held)),
            contract_fee_share_holding_json(&held)
        );
        assert_eq!(
            offer_json(Some(&offer)),
            contract_fee_share_offer_json(&offer)
        );
        assert_eq!(holding_json(None), JsonValue::Null);
        assert_eq!(offer_json(None), JsonValue::Null);
    }

    /// Platform refuses a purchase whose shares cost more than the buyer agreed to; the host
    /// gets the refusal's consensus code beside the result code.
    #[test]
    fn should_carry_the_consensus_code_of_a_purchase_priced_above_the_total_agreed() {
        let cause = ConsensusError::from(FeeSharePurchasePriceTooLowError::new(
            id(1),
            id(3),
            60_000_000,
            60_050_000,
        ));
        let result: PlatformWalletFFIResult = PlatformWalletError::Sdk(
            dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
                code: 41132,
                message: cause.to_string(),
                cause: Some(cause),
                receipt: None,
                state_around_block: None,
            }),
        )
        .into();
        assert_eq!(result.consensus_code, 41132);
        assert_eq!(
            result.consensus_kind,
            PlatformWalletFFIConsensusErrorKind::State
        );
    }
}
