//! Transfers and withdrawals held to a fee limit, and the preflight of a transfer.

use super::*;
use crate::test_fixtures::{
    expect_balances, message, p2pqkh_storing_persister, wallet_over, CountingResolver, HostSigner,
};
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::version::PlatformVersion;
use platform_wallet::test_support::TEST_PLATFORM_WALLET_MNEMONIC;
use platform_wallet::wallet::platform_addresses::PlatformAddressWallet;
use std::ffi::CString;

const FUNDED: Credits = 50_000_000_000;
const CORE_FEE_PER_BYTE: u32 = 1;
const TESTNET_ADDRESS: &str = "yMqShkrgjTRuReBGFpQr7FozEF1QcNBBYA";

/// The first protocol version with `P2pqkh` addresses, which pays no `P2pkh` address.
const SINCE: u32 = 16;

const DEDUCT: FeeStrategyStepFFI = FeeStrategyStepFFI {
    step_type: 0,
    index: 0,
};

/// A mock SDK that speaks `version` on a network proven to run it.
fn sdk_at(version: u32) -> dash_sdk::Sdk {
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(dashcore::Network::Testnet)
        .with_version(PlatformVersion::get(version).expect("a known version"))
        .build()
        .expect("mock sdk");
    sdk.mock_verified_protocol_version(version)
        .expect("a mock SDK takes a verified version");
    sdk
}

/// The recipient a transfer at `version` pays.
fn recipient(version: u32) -> PlatformAddress {
    if version < SINCE {
        PlatformAddress::P2pkh([0xEE; 20])
    } else {
        PlatformAddress::P2pqkh([0xEE; 32])
    }
}

fn own_addresses(wallet: &PlatformAddressWallet) -> Vec<PlatformAddress> {
    let own = wallet.p2pqkh_addresses();
    own.iter().map(|record| record.address()).collect()
}

/// The `P2pkh` addresses a spend of the test wallet chooses among: those a host signer is asked
/// about.
fn classical_addresses() -> Vec<PlatformAddress> {
    let wallet = wallet_over(sdk_at(SINCE), p2pqkh_storing_persister());
    let signer = HostSigner::holding_every_key();
    // The mock SDK answers no balance request: the plan ends once it has its candidates.
    let (unanswered, _) = preflight(&wallet, recipient(SINCE), FUNDED, &[DEDUCT], &signer);
    assert_ne!(unanswered.code, PlatformWalletFFIResultCode::Success);
    let addresses: Vec<_> = signer
        .offered()
        .into_iter()
        .map(|hash| PlatformAddress::P2pkh(hash.try_into().expect("a 20 byte hash")))
        .collect();
    assert!(!addresses.is_empty());
    addresses
}

/// `sdk` answers the lookup of all `candidates`, of which `funded` hold [`FUNDED`] each, and
/// the nonce lookup of `spent`.
fn fund(
    sdk: &dash_sdk::Sdk,
    candidates: &[PlatformAddress],
    funded: &[PlatformAddress],
    spent: &[PlatformAddress],
) {
    let balances: Vec<_> = candidates
        .iter()
        .map(|address| (*address, if funded.contains(address) { FUNDED } else { 0 }))
        .collect();
    expect_balances(sdk, &balances);
    let spent: Vec<_> = spent.iter().map(|address| (*address, FUNDED)).collect();
    expect_balances(sdk, &spent);
}

fn credit(bytes: &[u8], credits: Credits) -> PlatformAddressDestinationCreditFFI {
    PlatformAddressDestinationCreditFFI {
        destination: PlatformAddressDestinationFFI {
            bytes: bytes.as_ptr(),
            len: bytes.len(),
        },
        credits,
    }
}

const UNTOUCHED: TransferPreflightFFI = TransferPreflightFFI {
    can_transfer: true,
    fee_reserve: 7,
    input_count: 7,
    p2pqkh_input_count: 7,
    max_sendable: 7,
};

fn preflight(
    wallet: &PlatformAddressWallet,
    to: PlatformAddress,
    amount: Credits,
    fee_strategy: &[FeeStrategyStepFFI],
    signer: &HostSigner,
) -> (PlatformWalletFFIResult, TransferPreflightFFI) {
    let mut out = UNTOUCHED;
    let to = to.to_bytes();
    let outputs = [credit(&to, amount)];
    let handle = PLATFORM_ADDRESS_WALLET_STORAGE.insert(wallet.clone());
    let signer = signer.handle();
    let result = unsafe {
        platform_address_wallet_preflight_transfer_with_p2pqkh(
            handle,
            0,
            outputs.as_ptr(),
            outputs.len(),
            fee_strategy.as_ptr(),
            fee_strategy.len(),
            signer,
            &mut out,
        )
    };
    PLATFORM_ADDRESS_WALLET_STORAGE.remove(handle);
    unsafe { rs_sdk_ffi::dash_sdk_signer_destroy(signer) };
    (result, out)
}

fn transfer_within(
    wallet: &PlatformAddressWallet,
    to: PlatformAddress,
    amount: Credits,
    max_fee_credits: Credits,
    signer: &HostSigner,
    resolver: &CountingResolver,
) -> PlatformWalletFFIResult {
    let to = to.to_bytes();
    let outputs = [credit(&to, amount)];
    let handle = PLATFORM_ADDRESS_WALLET_STORAGE.insert(wallet.clone());
    let signer_handle = signer.handle();
    let resolver_handle = resolver.handle();
    let mut changeset = PlatformAddressChangeSetFFI {
        updated: std::ptr::NonNull::dangling().as_ptr(),
        updated_count: 7,
    };
    let result = unsafe {
        platform_address_wallet_transfer_typed_within_fee_limit_with_mnemonic_resolver(
            handle,
            0,
            InputSelectionType::Auto,
            std::ptr::null(),
            0,
            outputs.as_ptr(),
            outputs.len(),
            std::ptr::null(),
            0,
            max_fee_credits,
            signer_handle,
            resolver_handle,
            &mut changeset,
        )
    };
    PLATFORM_ADDRESS_WALLET_STORAGE.remove(handle);
    unsafe {
        rs_sdk_ffi::dash_sdk_signer_destroy(signer_handle);
        rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver_handle);
    }
    assert!(changeset.updated.is_null());
    assert_eq!(changeset.updated_count, 0);
    result
}

fn withdraw_within(
    wallet: &PlatformAddressWallet,
    amount: Option<Credits>,
    max_fee_credits: Credits,
    signer: &HostSigner,
    resolver: &CountingResolver,
) -> PlatformWalletFFIResult {
    let core_address = CString::new(TESTNET_ADDRESS).expect("no interior NUL");
    let handle = PLATFORM_ADDRESS_WALLET_STORAGE.insert(wallet.clone());
    let signer_handle = signer.handle();
    let resolver_handle = resolver.handle();
    let mut changeset = PlatformAddressChangeSetFFI {
        updated: std::ptr::NonNull::dangling().as_ptr(),
        updated_count: 7,
    };
    let result = unsafe {
        match amount {
            Some(amount) => {
                platform_address_wallet_withdraw_amount_to_address_within_fee_limit_with_mnemonic_resolver(
                    handle,
                    0,
                    amount,
                    core_address.as_ptr(),
                    CORE_FEE_PER_BYTE,
                    max_fee_credits,
                    signer_handle,
                    resolver_handle,
                    &mut changeset,
                )
            }
            None => {
                platform_address_wallet_withdraw_to_address_within_fee_limit_with_mnemonic_resolver(
                    handle,
                    0,
                    core_address.as_ptr(),
                    CORE_FEE_PER_BYTE,
                    max_fee_credits,
                    signer_handle,
                    resolver_handle,
                    &mut changeset,
                )
            }
        }
    };
    PLATFORM_ADDRESS_WALLET_STORAGE.remove(handle);
    unsafe {
        rs_sdk_ffi::dash_sdk_signer_destroy(signer_handle);
        rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver_handle);
    }
    assert!(changeset.updated.is_null());
    assert_eq!(changeset.updated_count, 0);
    result
}

/// The mock SDK answers the nonce lookup and no broadcast, so a withdrawal that was signed for
/// every input fails at the broadcast.
fn assert_signed_and_broadcast(result: &PlatformWalletFFIResult) {
    let message = message(result);
    assert!(
        message.contains("BroadcastStateTransitionRequest"),
        "{message}"
    );
}

/// As [`assert_signed_and_broadcast`], of a transfer: it is a pending operation of the wallet, whose
/// result is waited for after a broadcast nothing answered.
fn assert_transfer_sent(result: &PlatformWalletFFIResult) {
    let message = message(result);
    assert!(
        message.contains("WaitForStateTransitionResultRequest"),
        "{message}"
    );
}

/// Refused over the fee, with the fee the spend would keep and the limit it was given, and with
/// nothing signed.
fn assert_refused_over_the_fee(
    result: &PlatformWalletFFIResult,
    fee: Credits,
    limit: Credits,
    signer: &HostSigner,
) {
    assert_eq!(
        result.code,
        PlatformWalletFFIResultCode::ErrorAddressFeeAboveLimit,
        "{}",
        message(result)
    );
    assert_eq!(
        result.payment_delivery,
        PlatformWalletFFIPaymentDelivery::NotSent
    );
    let detail: serde_json::Value = serde_json::from_str(&message(result)).expect("JSON detail");
    assert_eq!(
        detail,
        serde_json::json!({"feeCredits": fee, "maxFeeCredits": limit})
    );
    assert!(signer.asked().is_empty());
}

fn hash_of(address: &PlatformAddress) -> Vec<u8> {
    address.to_bytes()[1..].to_vec()
}

/// Credits at a `P2pqkh` address alone: the preflight shows the fee the transfer keeps and the
/// most it can send, a limit below that fee refuses the transfer unsigned, and the fee itself as
/// the limit lets it be signed from the seed.
#[test]
fn should_hold_a_transfer_from_a_p2pqkh_address_to_the_fee_its_preflight_showed() {
    let sdk = sdk_at(SINCE);
    let wallet = wallet_over(sdk.clone(), p2pqkh_storing_persister());
    let own = own_addresses(&wallet);
    fund(&sdk, &own, &own[5..6], &own[5..6]);
    let signer = HostSigner::default();
    let amount = FUNDED / 2;

    let (result, shown) = preflight(&wallet, recipient(SINCE), amount, &[DEDUCT], &signer);
    assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
    assert!(shown.can_transfer);
    assert_eq!((shown.input_count, shown.p2pqkh_input_count), (1, 1));
    assert!(shown.fee_reserve > 0);
    assert_eq!(shown.max_sendable, FUNDED - shown.fee_reserve);
    // No fee strategy means the same one.
    let (_, by_default) = preflight(&wallet, recipient(SINCE), amount, &[], &signer);
    assert_eq!(by_default.fee_reserve, shown.fee_reserve);

    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
    let limit = shown.fee_reserve - 1;
    let refused = transfer_within(&wallet, recipient(SINCE), amount, limit, &signer, &resolver);
    assert_refused_over_the_fee(&refused, shown.fee_reserve, limit, &signer);

    for amount in [amount, shown.max_sendable] {
        // A wallet for each: the outcome of the first transfer is not known, which holds the
        // account.
        let wallet = wallet_over(sdk.clone(), p2pqkh_storing_persister());
        let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
        assert_transfer_sent(&transfer_within(
            &wallet,
            recipient(SINCE),
            amount,
            shown.fee_reserve,
            &signer,
            &resolver,
        ));
        assert_eq!(resolver.asked(), 1);
    }
}

/// Credits at an address of each kind: the preflight counts both, and the transfer held to its
/// fee is signed by the host for the `P2pkh` one alone.
#[test]
fn should_hold_a_transfer_from_addresses_of_both_kinds_to_the_fee_its_preflight_showed() {
    let sdk = sdk_at(SINCE);
    let wallet = wallet_over(sdk.clone(), p2pqkh_storing_persister());
    let own = own_addresses(&wallet);
    let classical = classical_addresses();
    let funded = [classical[0], own[0]];
    let candidates = [classical.as_slice(), own.as_slice()].concat();
    fund(&sdk, &candidates, &funded, &funded);
    let amount = FUNDED + FUNDED / 2;

    let (_, shown) = preflight(
        &wallet,
        recipient(SINCE),
        amount,
        &[DEDUCT],
        &HostSigner::holding_every_key(),
    );
    assert!(shown.can_transfer);
    assert_eq!((shown.input_count, shown.p2pqkh_input_count), (2, 1));
    assert_eq!(shown.max_sendable, 2 * FUNDED - shown.fee_reserve);
    // One address covers a smaller amount, at a smaller fee.
    let (_, smaller) = preflight(
        &wallet,
        recipient(SINCE),
        FUNDED / 2,
        &[DEDUCT],
        &HostSigner::holding_every_key(),
    );
    assert_eq!(smaller.input_count, 1);
    assert!(smaller.fee_reserve < shown.fee_reserve);

    // The fee shown for one input does not cover the two the larger amount needs.
    let signer = HostSigner::holding_every_key();
    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
    let refused = transfer_within(
        &wallet,
        recipient(SINCE),
        amount,
        smaller.fee_reserve,
        &signer,
        &resolver,
    );
    assert_refused_over_the_fee(&refused, shown.fee_reserve, smaller.fee_reserve, &signer);

    let signer = HostSigner::holding_every_key();
    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
    assert_transfer_sent(&transfer_within(
        &wallet,
        recipient(SINCE),
        amount,
        shown.fee_reserve,
        &signer,
        &resolver,
    ));
    assert_eq!(signer.asked(), vec![hash_of(&classical[0])]);
}

/// Below protocol version 16 the transfer spends `P2pkh` addresses alone, reads no mnemonic, and
/// is held to its fee all the same.
#[test]
fn should_hold_a_transfer_from_p2pkh_addresses_to_the_fee_its_preflight_showed() {
    let classical = classical_addresses();
    let sdk = sdk_at(SINCE - 1);
    let wallet = wallet_over(sdk.clone(), p2pqkh_storing_persister());
    fund(&sdk, &classical, &classical[..1], &classical[..1]);
    let to = recipient(SINCE - 1);
    let amount = FUNDED / 2;

    let (_, shown) = preflight(&wallet, to, amount, &[DEDUCT], &HostSigner::default());
    assert!(shown.can_transfer);
    assert_eq!((shown.input_count, shown.p2pqkh_input_count), (1, 0));
    assert_eq!(shown.max_sendable, FUNDED - shown.fee_reserve);

    let signer = HostSigner::default();
    let resolver = CountingResolver::new(None);
    let limit = shown.fee_reserve - 1;
    let refused = transfer_within(&wallet, to, amount, limit, &signer, &resolver);
    assert_refused_over_the_fee(&refused, shown.fee_reserve, limit, &signer);

    let signer = HostSigner::default();
    assert_transfer_sent(&transfer_within(
        &wallet,
        to,
        amount,
        shown.fee_reserve,
        &signer,
        &resolver,
    ));
    assert_eq!(resolver.asked(), 0);
    assert_eq!(signer.asked(), vec![hash_of(&classical[0])]);
}

/// An amount the account cannot fund is an answer, not an error: why, and what could be sent.
#[test]
fn should_answer_what_could_be_sent_when_the_amount_cannot_be() {
    let sdk = sdk_at(SINCE);
    let wallet = wallet_over(sdk.clone(), p2pqkh_storing_persister());
    let own = own_addresses(&wallet);
    fund(&sdk, &own, &own[..1], &[]);
    let signer = HostSigner::default();

    let (_, fits) = preflight(&wallet, recipient(SINCE), FUNDED / 2, &[DEDUCT], &signer);
    let (result, too_much) = preflight(&wallet, recipient(SINCE), FUNDED, &[DEDUCT], &signer);

    assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
    assert!(!message(&result).is_empty());
    assert!(!too_much.can_transfer);
    assert_eq!(
        (
            too_much.fee_reserve,
            too_much.input_count,
            too_much.p2pqkh_input_count
        ),
        (0, 0, 0)
    );
    assert_eq!(too_much.max_sendable, fits.max_sendable);
    assert_eq!(too_much.max_sendable, FUNDED - fits.fee_reserve);
}

/// A recipient of a type the network no longer credits is an error that carries the network's
/// consensus code and says that nothing was sent, and leaves `out` as it was.
#[test]
fn should_carry_the_consensus_code_of_a_recipient_type_no_longer_credited() {
    let sdk = sdk_at(SINCE);
    let wallet = wallet_over(sdk.clone(), p2pqkh_storing_persister());
    let own = own_addresses(&wallet);
    fund(&sdk, &own, &own[..1], &[]);
    let signer = HostSigner::default();

    for retired in [
        PlatformAddress::P2pkh([0xEE; 20]),
        PlatformAddress::P2sh([0xEE; 20]),
    ] {
        let (result, untouched) = preflight(&wallet, retired, FUNDED / 2, &[DEDUCT], &signer);

        assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(result.consensus_code, 10830, "{}", message(&result));
        assert_eq!(
            result.consensus_kind,
            PlatformWalletFFIConsensusErrorKind::Basic
        );
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        assert!(!result.retryable);
        assert_eq!(untouched.max_sendable, UNTOUCHED.max_sendable);
    }
    assert!(signer.asked().is_empty());
}

/// A recipient of a type the network does not have yet keeps its own codes, as not sent.
#[test]
fn should_carry_the_code_of_a_recipient_type_the_network_does_not_have_yet() {
    for (pinned, code) in [
        (
            false,
            PlatformWalletFFIResultCode::ErrorProtocolVersionNotActive,
        ),
        (
            true,
            PlatformWalletFFIResultCode::ErrorSdkPinnedBelowProtocolVersion,
        ),
    ] {
        let mut out = UNTOUCHED;
        let refused = Ok(TransferPreflight {
            plan: Err(PlatformWalletError::Sdk(
                dash_sdk::Error::ProtocolVersionNotActive {
                    method: "broadcast_state_transition",
                    required: SINCE,
                    feature: None,
                    network: SINCE - 1,
                    pinned,
                    cause: None,
                },
            )),
            max_sendable: 0,
        });
        let result = unsafe { write_transfer_preflight(refused, &mut out) };

        assert_eq!(result.code, code);
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        assert_eq!(out.max_sendable, UNTOUCHED.max_sendable);
    }
}

/// An amount below the smallest output is an answer, as one above the funds is: the rule's
/// text, and what could be sent.
#[test]
fn should_answer_what_could_be_sent_when_the_amount_is_below_the_minimum() {
    let sdk = sdk_at(SINCE);
    let wallet = wallet_over(sdk.clone(), p2pqkh_storing_persister());
    let own = own_addresses(&wallet);
    fund(&sdk, &own, &own[..1], &[]);
    let minimum = PlatformVersion::get(SINCE)
        .expect("a known version")
        .dpp
        .state_transitions
        .address_funds
        .min_output_amount;

    let (result, too_little) = preflight(
        &wallet,
        recipient(SINCE),
        minimum - 1,
        &[DEDUCT],
        &HostSigner::default(),
    );

    assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
    let reason = message(&result);
    assert!(reason.starts_with("Output amount"), "{reason}");
    assert!(!too_little.can_transfer);
    assert!(too_little.max_sendable > minimum);
}

/// A plan refused for a reason that is not the account's funds, such as a store that could not
/// be read, is an error and not an answer, and leaves `out` as it was.
#[test]
fn should_report_a_plan_that_failed_for_another_reason_as_an_error() {
    let mut out = UNTOUCHED;
    let failed = Ok(TransferPreflight {
        plan: Err(PlatformWalletError::PendingOperationStore(
            "unreadable".to_string(),
        )),
        max_sendable: 7,
    });
    let result = unsafe { write_transfer_preflight(failed, &mut out) };
    assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
    assert_eq!(out.max_sendable, UNTOUCHED.max_sendable);

    let cannot_fund = Ok(TransferPreflight {
        plan: Err(PlatformWalletError::AddressOperation("short".to_string())),
        max_sendable: 7,
    });
    let result = unsafe { write_transfer_preflight(cannot_fund, &mut out) };
    assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
    assert!(!out.can_transfer);
    assert_eq!(out.max_sendable, 7);
}

/// A call that cannot be made leaves `out` as it was.
#[test]
fn should_leave_the_transfer_preflight_untouched_when_the_call_cannot_be_made() {
    let wallet = wallet_over(sdk_at(SINCE), p2pqkh_storing_persister());
    let signer = HostSigner::default();
    let to = recipient(SINCE).to_bytes();
    let outputs = [credit(&to, FUNDED)];
    let signer_handle = signer.handle();
    let mut out = UNTOUCHED;

    // A fee strategy the automatic selection does not take.
    let second_input = [FeeStrategyStepFFI {
        step_type: 0,
        index: 1,
    }];
    let (refused, untouched) = preflight(&wallet, recipient(SINCE), FUNDED, &second_input, &signer);
    assert_ne!(refused.code, PlatformWalletFFIResultCode::Success);
    assert_eq!(untouched.max_sendable, UNTOUCHED.max_sendable);

    // No outputs, a handle that names no wallet, and no signer.
    let handle = PLATFORM_ADDRESS_WALLET_STORAGE.insert(wallet.clone());
    let calls = [
        (handle, 0, signer_handle),
        (u64::MAX, outputs.len(), signer_handle),
        (handle, outputs.len(), std::ptr::null_mut()),
    ];
    for (handle, count, signer_handle) in calls {
        let result = unsafe {
            platform_address_wallet_preflight_transfer_with_p2pqkh(
                handle,
                0,
                outputs.as_ptr(),
                count,
                std::ptr::null(),
                0,
                signer_handle,
                &mut out,
            )
        };
        assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(out.max_sendable, UNTOUCHED.max_sendable);
        assert!(out.can_transfer);
    }
    PLATFORM_ADDRESS_WALLET_STORAGE.remove(handle);
    unsafe { rs_sdk_ffi::dash_sdk_signer_destroy(signer_handle) };
}

/// A withdrawal is held to the fee its preflight showed: of everything, and of an amount.
#[test]
fn should_hold_a_withdrawal_to_the_fee_its_preflight_showed() {
    let sdk = sdk_at(SINCE);
    let wallet = wallet_over(sdk.clone(), p2pqkh_storing_persister());
    let own = own_addresses(&wallet);
    fund(&sdk, &own, &own[5..6], &own[5..6]);

    for amount in [None, Some(FUNDED / 2)] {
        let signer = HostSigner::default();
        let handle = PLATFORM_ADDRESS_WALLET_STORAGE.insert(wallet.clone());
        let signer_handle = signer.handle();
        let fee = unsafe {
            match amount {
                None => {
                    let mut out = WithdrawalPreflightFFI {
                        can_withdraw: false,
                        net_withdrawable: 0,
                        estimated_fee: 0,
                    };
                    super::super::platform_address_wallet_preflight_withdrawal_with_p2pqkh(
                        handle,
                        0,
                        CORE_FEE_PER_BYTE,
                        signer_handle,
                        &mut out,
                    );
                    assert!(out.can_withdraw);
                    out.estimated_fee
                }
                Some(amount) => {
                    let mut out = WithdrawalAmountPreflightFFI {
                        can_withdraw: false,
                        amount: 0,
                        estimated_fee: 0,
                        input_count: 0,
                        min_withdrawable: 0,
                        max_withdrawable: 0,
                    };
                    super::super::platform_address_wallet_preflight_withdrawal_amount_with_p2pqkh(
                        handle,
                        0,
                        amount,
                        CORE_FEE_PER_BYTE,
                        signer_handle,
                        &mut out,
                    );
                    assert!(out.can_withdraw);
                    out.estimated_fee
                }
            }
        };
        PLATFORM_ADDRESS_WALLET_STORAGE.remove(handle);
        unsafe { rs_sdk_ffi::dash_sdk_signer_destroy(signer_handle) };

        let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
        let refused = withdraw_within(&wallet, amount, fee - 1, &signer, &resolver);
        assert_refused_over_the_fee(&refused, fee, fee - 1, &signer);

        let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
        assert_signed_and_broadcast(&withdraw_within(&wallet, amount, fee, &signer, &resolver));
        assert_eq!(resolver.asked(), 1);
    }
}
