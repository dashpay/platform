//! The `_with_wait_result` forms of the Platform address writes: the transfers, the
//! withdrawals and the fundings from an asset lock.

use super::keys_names_teams::refused_alike;
use super::*;
use crate::platform_address_types::{
    FundingAddressEntryFFI, InputSelectionType, PlatformAddressChangeSetFFI,
    PlatformAddressDestinationFundingFFI, PlatformAddressFFI,
};
use crate::platform_addresses::*;
use rs_sdk_ffi::MnemonicResolverHandle;

/// One address export with the name it reports a panic under: the constant its source gives
/// the panic guard, as written and as valued, and the name a host has seen in the message.
struct AddressOperation {
    export: &'static str,
    constant: &'static str,
    value: &'static str,
    seen_by_hosts: &'static str,
}

macro_rules! operation {
    ($export:literal, $constant:ident, $seen_by_hosts:literal) => {
        AddressOperation {
            export: $export,
            constant: stringify!($constant),
            value: $constant,
            seen_by_hosts: $seen_by_hosts,
        }
    };
}

/// The address exports report a panic under the name of what they do, as they did before
/// the panic guard was one helper, and not under their own name.
const ADDRESS_OPERATIONS: &[AddressOperation] = &[
    operation!(
        "platform_address_wallet_transfer",
        TRANSFER_OPERATION,
        "platform address transfer"
    ),
    operation!(
        "platform_address_wallet_transfer_typed",
        TRANSFER_OPERATION,
        "platform address transfer"
    ),
    operation!(
        "platform_address_wallet_transfer_typed_with_mnemonic_resolver",
        TRANSFER_OPERATION,
        "platform address transfer"
    ),
    operation!(
        "platform_address_wallet_transfer_typed_within_fee_limit_with_mnemonic_resolver",
        TRANSFER_OPERATION,
        "platform address transfer"
    ),
    operation!(
        "platform_address_wallet_withdraw",
        WITHDRAWAL_OPERATION,
        "platform address withdrawal"
    ),
    operation!(
        "platform_address_wallet_withdraw_to_address",
        WITHDRAWAL_OPERATION,
        "platform address withdrawal"
    ),
    operation!(
        "platform_address_wallet_withdraw_amount_to_address",
        WITHDRAWAL_OPERATION,
        "platform address withdrawal"
    ),
    operation!(
        "platform_address_wallet_withdraw_to_address_with_mnemonic_resolver",
        WITHDRAWAL_OPERATION,
        "platform address withdrawal"
    ),
    operation!(
        "platform_address_wallet_withdraw_amount_to_address_with_mnemonic_resolver",
        WITHDRAWAL_OPERATION,
        "platform address withdrawal"
    ),
    operation!(
        "platform_address_wallet_withdraw_to_address_within_fee_limit_with_mnemonic_resolver",
        WITHDRAWAL_OPERATION,
        "platform address withdrawal"
    ),
    operation!(
        "platform_address_wallet_withdraw_amount_to_address_within_fee_limit_with_mnemonic_resolver",
        WITHDRAWAL_OPERATION,
        "platform address withdrawal"
    ),
    operation!(
        "platform_address_wallet_fund_from_asset_lock_signer",
        FUNDING_OPERATION,
        "platform-address funding"
    ),
    operation!(
        "platform_address_wallet_fund_from_asset_lock_signer_typed",
        FUNDING_OPERATION,
        "platform-address funding"
    ),
    operation!(
        "platform_address_wallet_fund_from_asset_lock_external_signer",
        EXTERNAL_FUNDING_OPERATION,
        "external platform-address funding"
    ),
    operation!(
        "platform_address_wallet_fund_from_asset_lock_external_signer_typed",
        EXTERNAL_FUNDING_OPERATION,
        "external platform-address funding"
    ),
    operation!(
        "platform_address_wallet_resume_fund_from_asset_lock_signer",
        RESUMED_FUNDING_OPERATION,
        "resumed platform-address funding"
    ),
    operation!(
        "platform_address_wallet_resume_fund_from_asset_lock_signer_typed",
        RESUMED_FUNDING_OPERATION,
        "resumed platform-address funding"
    ),
    operation!(
        "platform_address_wallet_resume_fund_from_asset_lock_external_signer",
        RESUMED_EXTERNAL_FUNDING_OPERATION,
        "resumed external platform-address funding"
    ),
    operation!(
        "platform_address_wallet_resume_fund_from_asset_lock_external_signer_typed",
        RESUMED_EXTERNAL_FUNDING_OPERATION,
        "resumed external platform-address funding"
    ),
    operation!(
        "platform_address_wallet_resume_fund_from_asset_lock_to_recorded_recipients_signer",
        RECORDED_RECIPIENTS_RESUME_OPERATION,
        "resumed platform-address funding to recorded recipients"
    ),
    operation!(
        "platform_address_wallet_refund_unpayable_external_funding_signer",
        EXTERNAL_FUNDING_REFUND_OPERATION,
        "refund of an external platform-address funding"
    ),
];

/// What an exported write gives the panic guard as its operation, as its source writes it:
/// for an address write the constant that holds the name, for any other its own name in
/// quotes.
pub(super) fn operation_of(plain: &str) -> String {
    ADDRESS_OPERATIONS
        .iter()
        .find(|operation| operation.export == plain)
        .map_or_else(
            || format!("\"{plain}\""),
            |operation| operation.constant.to_string(),
        )
}

/// The name in a panic's message is read by hosts and by people: each address export keeps
/// the one it had. The source check holds an export to its constant, and this holds the
/// constant to the name.
#[test]
fn should_report_a_panic_in_each_address_write_under_the_name_hosts_have_seen() {
    assert_eq!(ADDRESS_OPERATIONS.len(), 21);
    for operation in ADDRESS_OPERATIONS {
        assert_eq!(
            operation.value, operation.seen_by_hosts,
            "{} reports a panic as {}",
            operation.export, operation.constant
        );
    }
}

/// A write of each of these families hands its host the evidence in the one shape, under its
/// own step.
#[test]
fn should_write_a_step_of_each_address_write_under_its_own_name() {
    for (step, name) in [
        (WriteStep::AddressFundsTransfer, "address_funds_transfer"),
        (
            WriteStep::AddressCreditWithdrawal,
            "address_credit_withdrawal",
        ),
        (
            WriteStep::AddressFundingFromAssetLock,
            "address_funding_from_asset_lock",
        ),
    ] {
        let written = Written {
            value: 7u64,
            evidence: WriteEvidence::waited(step, wait()),
        };
        let mut out: *mut c_char = ptr::null_mut();

        let result = unsafe {
            guarded_write(
                "the write",
                WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
                &mut out,
                |evidence| {
                    assert_eq!(keep(evidence, written), 7);
                    PlatformWalletFFIResult::ok()
                },
            )
        };

        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(
            unsafe { take_string(out) },
            Some(json!({"steps": [{
                "step": name,
                "wait_result": wait_result_to_json(&wait()),
                "absent": null,
            }]}))
        );
    }
}

/// A funding that panics is reported as the funding guard reported it before the helper: the
/// asset lock may have been broadcast, and the guidance names the resume.
#[test]
fn should_report_a_panicked_funding_as_a_lock_that_may_have_been_broadcast() {
    let mut out: *mut c_char = ptr::NonNull::dangling().as_ptr();

    let mut guarded = unsafe {
        guarded_write(FUNDING_OPERATION, WritePanic::funding(), &mut out, |_| {
            panic!("the proof did not verify")
        })
    };
    let mut before =
        crate::error::catch_funding_panic(FUNDING_OPERATION, || panic!("the proof did not verify"));

    assert!(out.is_null());
    assert_eq!(
        guarded.code,
        PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed
    );
    assert_eq!(failure_parts(&guarded), failure_parts(&before));
    unsafe {
        crate::error::platform_wallet_ffi_result_free(&mut guarded);
        crate::error::platform_wallet_ffi_result_free(&mut before);
    }
}

/// The parts of a failed result a host reads.
fn failure_parts(
    result: &PlatformWalletFFIResult,
) -> (
    PlatformWalletFFIResultCode,
    String,
    crate::error::PlatformWalletFFIPaymentDelivery,
    bool,
) {
    (
        result.code,
        message(result),
        result.payment_delivery,
        result.retryable,
    )
}

/// Each address write shares its body with its `_with_wait_result` form: the same inputs are
/// refused with the same code and message, and a refused call hands out no evidence. A real
/// signer, a Core address of the right form and an unknown wallet take every call past its
/// marshalling to the wallet lookup. The mnemonic resolver is never read before that lookup,
/// so one that points nowhere will do.
#[test]
fn should_refuse_the_same_inputs_in_both_forms_of_each_address_write() {
    let signer = refusing_signer();
    let resolver = ptr::NonNull::<MnemonicResolverHandle>::dangling().as_ptr();
    let core_address = key_wallet::PlatformP2PKHAddress::new([7; 20])
        .to_address(dashcore::Network::Testnet)
        .to_string();
    let core_address = CString::new(core_address).unwrap();
    let core_address = core_address.as_ptr();
    let script = [0x76u8, 0xa9, 0x14];
    let auto = InputSelectionType::Auto;
    let own = PlatformAddress::P2pqkh([0x0A; 32]).to_bytes();
    let remainder = [FundingAddressEntryFFI {
        address: PlatformAddressFFI {
            address_type: 0,
            hash: [0x11; 20],
        },
        has_balance: false,
        balance: 0,
    }];
    let typed_remainder = [PlatformAddressDestinationFundingFFI {
        destination: PlatformAddressDestinationFFI {
            bytes: own.as_ptr(),
            len: own.len(),
        },
        has_credits: false,
        credits: 0,
    }];
    let out_point = OutPointFFI {
        txid: [3; 32],
        vout: 0,
    };
    let out_point: *const OutPointFFI = &out_point;
    let mut changeset = PlatformAddressChangeSetFFI::empty();
    let changeset: *mut PlatformAddressChangeSetFFI = &mut changeset;
    let no_context = ptr::null_mut();

    let refused = unsafe {
        vec![
            // Transfers.
            refused_alike(
                "transfer",
                || {
                    platform_address_wallet_transfer(
                        NO_WALLET,
                        0,
                        auto,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        signer,
                        changeset,
                    )
                },
                |out| {
                    platform_address_wallet_transfer_with_wait_result(
                        NO_WALLET,
                        0,
                        auto,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        signer,
                        changeset,
                        out,
                    )
                },
            ),
            refused_alike(
                "typed transfer",
                || {
                    platform_address_wallet_transfer_typed(
                        NO_WALLET,
                        0,
                        auto,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        signer,
                        changeset,
                    )
                },
                |out| {
                    platform_address_wallet_transfer_typed_with_wait_result(
                        NO_WALLET,
                        0,
                        auto,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        signer,
                        changeset,
                        out,
                    )
                },
            ),
            refused_alike(
                "typed transfer with a resolver",
                || {
                    platform_address_wallet_transfer_typed_with_mnemonic_resolver(
                        NO_WALLET,
                        0,
                        auto,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        signer,
                        resolver,
                        changeset,
                    )
                },
                |out| {
                    platform_address_wallet_transfer_typed_with_mnemonic_resolver_with_wait_result(
                        NO_WALLET,
                        0,
                        auto,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        signer,
                        resolver,
                        changeset,
                        out,
                    )
                },
            ),
            refused_alike(
                "typed transfer within a fee limit",
                || {
                    platform_address_wallet_transfer_typed_within_fee_limit_with_mnemonic_resolver(
                        NO_WALLET,
                        0,
                        auto,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        9,
                        signer,
                        resolver,
                        changeset,
                    )
                },
                |out| {
                    platform_address_wallet_transfer_typed_within_fee_limit_with_mnemonic_resolver_with_wait_result(
                        NO_WALLET, 0, auto, ptr::null(), 0, ptr::null(), 0, ptr::null(), 0, 9, signer, resolver,
                        changeset, out,
                    )
                },
            ),
            // Withdrawals.
            refused_alike(
                "withdrawal to a script",
                || {
                    platform_address_wallet_withdraw(
                        NO_WALLET,
                        0,
                        auto,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        script.as_ptr(),
                        script.len(),
                        1,
                        ptr::null(),
                        0,
                        signer,
                        changeset,
                    )
                },
                |out| {
                    platform_address_wallet_withdraw_with_wait_result(
                        NO_WALLET,
                        0,
                        auto,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        script.as_ptr(),
                        script.len(),
                        1,
                        ptr::null(),
                        0,
                        signer,
                        changeset,
                        out,
                    )
                },
            ),
            refused_alike(
                "withdrawal to an address",
                || {
                    platform_address_wallet_withdraw_to_address(
                        NO_WALLET,
                        0,
                        auto,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        core_address,
                        1,
                        ptr::null(),
                        0,
                        signer,
                        changeset,
                    )
                },
                |out| {
                    platform_address_wallet_withdraw_to_address_with_wait_result(
                        NO_WALLET,
                        0,
                        auto,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        core_address,
                        1,
                        ptr::null(),
                        0,
                        signer,
                        changeset,
                        out,
                    )
                },
            ),
            refused_alike(
                "withdrawal of an amount",
                || {
                    platform_address_wallet_withdraw_amount_to_address(
                        NO_WALLET,
                        0,
                        1_000,
                        core_address,
                        1,
                        signer,
                        changeset,
                    )
                },
                |out| {
                    platform_address_wallet_withdraw_amount_to_address_with_wait_result(
                        NO_WALLET,
                        0,
                        1_000,
                        core_address,
                        1,
                        signer,
                        changeset,
                        out,
                    )
                },
            ),
            refused_alike(
                "withdrawal with a resolver",
                || {
                    platform_address_wallet_withdraw_to_address_with_mnemonic_resolver(
                        NO_WALLET,
                        0,
                        auto,
                        ptr::null(),
                        0,
                        core_address,
                        1,
                        ptr::null(),
                        0,
                        signer,
                        resolver,
                        changeset,
                    )
                },
                |out| {
                    platform_address_wallet_withdraw_to_address_with_mnemonic_resolver_with_wait_result(
                        NO_WALLET, 0, auto, ptr::null(), 0, core_address, 1, ptr::null(), 0, signer, resolver,
                        changeset, out,
                    )
                },
            ),
            refused_alike(
                "withdrawal of an amount with a resolver",
                || {
                    platform_address_wallet_withdraw_amount_to_address_with_mnemonic_resolver(
                        NO_WALLET,
                        0,
                        1_000,
                        core_address,
                        1,
                        signer,
                        resolver,
                        changeset,
                    )
                },
                |out| {
                    platform_address_wallet_withdraw_amount_to_address_with_mnemonic_resolver_with_wait_result(
                        NO_WALLET, 0, 1_000, core_address, 1, signer, resolver, changeset, out,
                    )
                },
            ),
            refused_alike(
                "withdrawal within a fee limit",
                || {
                    platform_address_wallet_withdraw_to_address_within_fee_limit_with_mnemonic_resolver(
                        NO_WALLET, 0, core_address, 1, 9, signer, resolver, changeset,
                    )
                },
                |out| {
                    platform_address_wallet_withdraw_to_address_within_fee_limit_with_mnemonic_resolver_with_wait_result(
                        NO_WALLET, 0, core_address, 1, 9, signer, resolver, changeset, out,
                    )
                },
            ),
            refused_alike(
                "withdrawal of an amount within a fee limit",
                || {
                    platform_address_wallet_withdraw_amount_to_address_within_fee_limit_with_mnemonic_resolver(
                        NO_WALLET, 0, 1_000, core_address, 1, 9, signer, resolver, changeset,
                    )
                },
                |out| {
                    platform_address_wallet_withdraw_amount_to_address_within_fee_limit_with_mnemonic_resolver_with_wait_result(
                        NO_WALLET, 0, 1_000, core_address, 1, 9, signer, resolver, changeset, out,
                    )
                },
            ),
            // Fundings from an asset lock.
            refused_alike(
                "funding",
                || {
                    platform_address_wallet_fund_from_asset_lock_signer(
                        NO_WALLET,
                        100_000,
                        u64::MAX,
                        0,
                        0,
                        remainder.as_ptr(),
                        1,
                        ptr::null(),
                        0,
                        signer,
                        resolver,
                        changeset,
                        None,
                        no_context,
                    )
                },
                |out| {
                    platform_address_wallet_fund_from_asset_lock_signer_with_wait_result(
                        NO_WALLET,
                        100_000,
                        u64::MAX,
                        0,
                        0,
                        remainder.as_ptr(),
                        1,
                        ptr::null(),
                        0,
                        signer,
                        resolver,
                        changeset,
                        None,
                        no_context,
                        out,
                    )
                },
            ),
            refused_alike(
                "typed funding",
                || {
                    platform_address_wallet_fund_from_asset_lock_signer_typed(
                        NO_WALLET,
                        100_000,
                        u64::MAX,
                        0,
                        0,
                        typed_remainder.as_ptr(),
                        1,
                        signer,
                        resolver,
                        changeset,
                        None,
                        no_context,
                    )
                },
                |out| {
                    platform_address_wallet_fund_from_asset_lock_signer_typed_with_wait_result(
                        NO_WALLET,
                        100_000,
                        u64::MAX,
                        0,
                        0,
                        typed_remainder.as_ptr(),
                        1,
                        signer,
                        resolver,
                        changeset,
                        None,
                        no_context,
                        out,
                    )
                },
            ),
            refused_alike(
                "resumed funding",
                || {
                    platform_address_wallet_resume_fund_from_asset_lock_signer(
                        NO_WALLET,
                        out_point,
                        0,
                        remainder.as_ptr(),
                        1,
                        ptr::null(),
                        0,
                        signer,
                        resolver,
                        changeset,
                    )
                },
                |out| {
                    platform_address_wallet_resume_fund_from_asset_lock_signer_with_wait_result(
                        NO_WALLET,
                        out_point,
                        0,
                        remainder.as_ptr(),
                        1,
                        ptr::null(),
                        0,
                        signer,
                        resolver,
                        changeset,
                        out,
                    )
                },
            ),
            refused_alike(
                "resumed typed funding",
                || {
                    platform_address_wallet_resume_fund_from_asset_lock_signer_typed(
                        NO_WALLET,
                        out_point,
                        0,
                        typed_remainder.as_ptr(),
                        1,
                        signer,
                        resolver,
                        changeset,
                    )
                },
                |out| {
                    platform_address_wallet_resume_fund_from_asset_lock_signer_typed_with_wait_result(
                        NO_WALLET,
                        out_point,
                        0,
                        typed_remainder.as_ptr(),
                        1,
                        signer,
                        resolver,
                        changeset,
                        out,
                    )
                },
            ),
            refused_alike(
                "external funding",
                || {
                    platform_address_wallet_fund_from_asset_lock_external_signer(
                        NO_WALLET,
                        100_000,
                        u64::MAX,
                        0,
                        0,
                        remainder.as_ptr(),
                        1,
                        ptr::null(),
                        0,
                        signer,
                        resolver,
                        changeset,
                        None,
                        no_context,
                    )
                },
                |out| {
                    platform_address_wallet_fund_from_asset_lock_external_signer_with_wait_result(
                        NO_WALLET,
                        100_000,
                        u64::MAX,
                        0,
                        0,
                        remainder.as_ptr(),
                        1,
                        ptr::null(),
                        0,
                        signer,
                        resolver,
                        changeset,
                        None,
                        no_context,
                        out,
                    )
                },
            ),
            refused_alike(
                "external typed funding",
                || {
                    platform_address_wallet_fund_from_asset_lock_external_signer_typed(
                        NO_WALLET,
                        100_000,
                        u64::MAX,
                        0,
                        0,
                        typed_remainder.as_ptr(),
                        1,
                        signer,
                        resolver,
                        changeset,
                        None,
                        no_context,
                    )
                },
                |out| {
                    platform_address_wallet_fund_from_asset_lock_external_signer_typed_with_wait_result(
                        NO_WALLET,
                        100_000,
                        u64::MAX,
                        0,
                        0,
                        typed_remainder.as_ptr(),
                        1,
                        signer,
                        resolver,
                        changeset,
                        None,
                        no_context,
                        out,
                    )
                },
            ),
            refused_alike(
                "resumed external funding",
                || {
                    platform_address_wallet_resume_fund_from_asset_lock_external_signer(
                        NO_WALLET,
                        out_point,
                        0,
                        remainder.as_ptr(),
                        1,
                        ptr::null(),
                        0,
                        signer,
                        resolver,
                        changeset,
                    )
                },
                |out| {
                    platform_address_wallet_resume_fund_from_asset_lock_external_signer_with_wait_result(
                        NO_WALLET,
                        out_point,
                        0,
                        remainder.as_ptr(),
                        1,
                        ptr::null(),
                        0,
                        signer,
                        resolver,
                        changeset,
                        out,
                    )
                },
            ),
            refused_alike(
                "resumed external typed funding",
                || {
                    platform_address_wallet_resume_fund_from_asset_lock_external_signer_typed(
                        NO_WALLET,
                        out_point,
                        0,
                        typed_remainder.as_ptr(),
                        1,
                        signer,
                        resolver,
                        changeset,
                    )
                },
                |out| {
                    platform_address_wallet_resume_fund_from_asset_lock_external_signer_typed_with_wait_result(
                        NO_WALLET,
                        out_point,
                        0,
                        typed_remainder.as_ptr(),
                        1,
                        signer,
                        resolver,
                        changeset,
                        out,
                    )
                },
            ),
            refused_alike(
                "resumed funding to the recorded recipients",
                || {
                    platform_address_wallet_resume_fund_from_asset_lock_to_recorded_recipients_signer(
                        NO_WALLET, out_point, signer, resolver, changeset,
                    )
                },
                |out| {
                    platform_address_wallet_resume_fund_from_asset_lock_to_recorded_recipients_signer_with_wait_result(
                        NO_WALLET, out_point, signer, resolver, changeset, out,
                    )
                },
            ),
            refused_alike(
                "refund of an external funding",
                || {
                    platform_address_wallet_refund_unpayable_external_funding_signer(
                        NO_WALLET,
                        out_point,
                        typed_remainder.as_ptr(),
                        1,
                        signer,
                        resolver,
                        changeset,
                    )
                },
                |out| {
                    platform_address_wallet_refund_unpayable_external_funding_signer_with_wait_result(
                        NO_WALLET,
                        out_point,
                        typed_remainder.as_ptr(),
                        1,
                        signer,
                        resolver,
                        changeset,
                        out,
                    )
                },
            ),
        ]
    };
    unsafe { rs_sdk_ffi::dash_sdk_signer_destroy(signer) };

    assert_eq!(refused.len(), 21);
    for (name, code) in refused {
        assert_eq!(code, PlatformWalletFFIResultCode::NotFound, "{name}");
    }
}
