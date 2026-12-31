//! Withdrawals that spend the wallet's own `P2pqkh` addresses, and their preflights.

use super::*;
use crate::runtime::{runtime, PANIC_ON_NEXT_USE};
use crate::test_fixtures::{
    assert_overtaken, expect_balances, message, noop_persister, p2pqkh_storing_persister,
    wallet_over, CountingResolver, HostSigner,
};
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::state_transition::address_credit_withdrawal_transition::AddressCreditWithdrawalTransition;
use dpp::version::PlatformVersion;
use platform_wallet::test_support::TEST_PLATFORM_WALLET_MNEMONIC;
use platform_wallet::wallet::platform_addresses::PlatformAddressWallet;
use std::ffi::CString;

const FUNDED: Credits = 50_000_000_000;
const CORE_FEE_PER_BYTE: u32 = 1;
const TESTNET_ADDRESS: &str = "yMqShkrgjTRuReBGFpQr7FozEF1QcNBBYA";

/// The first protocol version with `P2pqkh` addresses.
const SINCE: u32 = 16;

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

/// A preflight of everything on addresses holding `held`: all of it less the fee, which is the
/// estimate for that many inputs and, where the version charges for bytes, what they cost.
fn assert_leaves_the_fee(preflight: &WithdrawalPreflightFFI, inputs: usize, held: Credits) {
    let version = PlatformVersion::get(SINCE).expect("a known version");
    let by_count = AddressCreditWithdrawalTransition::estimate_min_fee(inputs, false, version);
    if version.dpp.methods.archive_fee.is_none() {
        assert_eq!(preflight.estimated_fee, by_count);
    } else {
        assert!(preflight.estimated_fee >= by_count);
    }
    assert_eq!(preflight.net_withdrawable, held - preflight.estimated_fee);
}

/// The `P2pkh` addresses a withdrawal of the test wallet chooses among: those a host signer is
/// asked about.
fn classical_addresses() -> Vec<PlatformAddress> {
    let wallet = wallet_over(sdk_at(SINCE), p2pqkh_storing_persister());
    let signer = HostSigner::holding_every_key();
    // The mock SDK answers no balance request: the plan ends once it has its candidates.
    let (_, preflight) = preflight(&wallet, &signer);
    assert!(!preflight.can_withdraw);
    let addresses: Vec<_> = signer
        .offered()
        .into_iter()
        .map(|hash| PlatformAddress::P2pkh(hash.try_into().expect("a 20 byte hash")))
        .collect();
    assert!(!addresses.is_empty());
    addresses
}

fn own_addresses(wallet: &PlatformAddressWallet) -> Vec<PlatformAddress> {
    let own = wallet.p2pqkh_addresses();
    own.iter().map(|record| record.address()).collect()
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

fn preflight(
    wallet: &PlatformAddressWallet,
    signer: &HostSigner,
) -> (PlatformWalletFFIResult, WithdrawalPreflightFFI) {
    let mut out = WithdrawalPreflightFFI {
        can_withdraw: false,
        net_withdrawable: 0,
        estimated_fee: 0,
    };
    let handle = PLATFORM_ADDRESS_WALLET_STORAGE.insert(wallet.clone());
    let signer = signer.handle();
    let result = unsafe {
        platform_address_wallet_preflight_withdrawal_with_p2pqkh(
            handle,
            0,
            CORE_FEE_PER_BYTE,
            signer,
            &mut out,
        )
    };
    PLATFORM_ADDRESS_WALLET_STORAGE.remove(handle);
    unsafe { rs_sdk_ffi::dash_sdk_signer_destroy(signer) };
    (result, out)
}

fn preflight_amount(
    wallet: &PlatformAddressWallet,
    amount: Credits,
    signer: &HostSigner,
) -> WithdrawalAmountPreflightFFI {
    let mut out = WithdrawalAmountPreflightFFI {
        can_withdraw: false,
        amount: 0,
        estimated_fee: 0,
        input_count: 0,
        min_withdrawable: 0,
        max_withdrawable: 0,
    };
    let handle = PLATFORM_ADDRESS_WALLET_STORAGE.insert(wallet.clone());
    let signer = signer.handle();
    let result = unsafe {
        platform_address_wallet_preflight_withdrawal_amount_with_p2pqkh(
            handle,
            0,
            amount,
            CORE_FEE_PER_BYTE,
            signer,
            &mut out,
        )
    };
    PLATFORM_ADDRESS_WALLET_STORAGE.remove(handle);
    unsafe { rs_sdk_ffi::dash_sdk_signer_destroy(signer) };
    assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
    out
}

enum Take<'a> {
    Everything,
    Amount(Credits),
    /// The same amount from each of the named addresses.
    From(&'a [PlatformAddress], Credits),
}

fn withdraw(
    wallet: &PlatformAddressWallet,
    take: Take,
    signer: &HostSigner,
    resolver: &CountingResolver,
) -> PlatformWalletFFIResult {
    withdraw_to(TESTNET_ADDRESS, wallet, take, signer, resolver)
}

fn withdraw_to(
    core_address: &str,
    wallet: &PlatformAddressWallet,
    take: Take,
    signer: &HostSigner,
    resolver: &CountingResolver,
) -> PlatformWalletFFIResult {
    let core_address = CString::new(core_address).expect("no interior NUL");
    let handle = PLATFORM_ADDRESS_WALLET_STORAGE.insert(wallet.clone());
    let signer_handle = signer.handle();
    let resolver_handle = resolver.handle();
    let mut changeset = PlatformAddressChangeSetFFI {
        updated: std::ptr::NonNull::dangling().as_ptr(),
        updated_count: 7,
    };
    let result = if let Take::Amount(amount) = take {
        unsafe {
            platform_address_wallet_withdraw_amount_to_address_with_mnemonic_resolver(
                handle,
                0,
                amount,
                core_address.as_ptr(),
                CORE_FEE_PER_BYTE,
                signer_handle,
                resolver_handle,
                &mut changeset,
            )
        }
    } else {
        let (input_type, addresses, credits) = match take {
            Take::From(addresses, credits) => (InputSelectionType::Explicit, addresses, credits),
            _ => (InputSelectionType::Auto, &[][..], 0),
        };
        let bytes: Vec<_> = addresses.iter().map(PlatformAddress::to_bytes).collect();
        let inputs: Vec<_> = bytes.iter().map(|bytes| input(bytes, credits)).collect();
        unsafe {
            platform_address_wallet_withdraw_to_address_with_mnemonic_resolver(
                handle,
                0,
                input_type,
                inputs.as_ptr(),
                inputs.len(),
                core_address.as_ptr(),
                CORE_FEE_PER_BYTE,
                std::ptr::null(),
                0,
                signer_handle,
                resolver_handle,
                &mut changeset,
            )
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

fn input(bytes: &[u8], credits: Credits) -> PlatformAddressDestinationCreditFFI {
    PlatformAddressDestinationCreditFFI {
        destination: PlatformAddressDestinationFFI {
            bytes: bytes.as_ptr(),
            len: bytes.len(),
        },
        credits,
    }
}

/// The mock SDK answers the nonce lookup, and neither the broadcast nor the result wait, so a
/// withdrawal that was signed for every input is sent and its outcome stays unknown.
fn assert_signed_and_sent(result: &PlatformWalletFFIResult) {
    let message = message(result);
    assert!(
        message.contains("WaitForStateTransitionResultRequest"),
        "{message}"
    );
    assert_eq!(
        result.payment_delivery,
        PlatformWalletFFIPaymentDelivery::MaybeSent
    );
}

fn hash_of(address: &PlatformAddress) -> Vec<u8> {
    address.to_bytes()[1..].to_vec()
}

/// A wallet whose credits are all at a `P2pqkh` address: the preflights that do not count those
/// see nothing, the ones that do promise what the withdrawal then signs for from the seed alone.
#[test]
fn should_withdraw_from_p2pqkh_addresses_alone_what_the_preflight_promised() {
    let sdk = sdk_at(SINCE);
    let wallet = wallet_over(sdk.clone(), p2pqkh_storing_persister());
    let own = own_addresses(&wallet);
    fund(&sdk, &own, &own[5..6], &own[5..6]);
    let signer = HostSigner::default();

    let (result, everything) = preflight(&wallet, &signer);
    assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
    assert!(everything.can_withdraw);
    assert_leaves_the_fee(&everything, 1, FUNDED);

    let most = preflight_amount(&wallet, everything.net_withdrawable, &signer);
    assert!(most.can_withdraw);
    assert_eq!(most.input_count, 1);
    assert_eq!(most.max_withdrawable, everything.net_withdrawable);
    let too_much = preflight_amount(&wallet, everything.net_withdrawable + 1, &signer);
    assert!(!too_much.can_withdraw);
    assert_eq!(too_much.max_withdrawable, everything.net_withdrawable);

    // A wallet for each: the outcome of a withdrawal is not known here, which holds the account.
    for take in [Take::Everything, Take::Amount(most.amount)] {
        let wallet = wallet_over(sdk.clone(), p2pqkh_storing_persister());
        let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
        assert_signed_and_sent(&withdraw(&wallet, take, &signer, &resolver));
        assert_eq!(resolver.asked(), 1);
    }
    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
    let refused = withdraw(
        &wallet,
        Take::Amount(most.max_withdrawable + 1),
        &signer,
        &resolver,
    );
    assert_eq!(
        refused.code,
        PlatformWalletFFIResultCode::ErrorWithdrawalAmountOutOfRange
    );
    assert!(signer.asked().is_empty());
}

/// Credits at an address of each kind: both count, each input adds its fee, and the host signs
/// for the `P2pkh` one alone.
#[test]
fn should_withdraw_from_addresses_of_both_kinds_what_the_preflight_promised() {
    let sdk = sdk_at(SINCE);
    let wallet = wallet_over(sdk.clone(), p2pqkh_storing_persister());
    let own = own_addresses(&wallet);
    let classical = classical_addresses();
    let funded = [classical[0], own[0]];
    let candidates = [classical.as_slice(), own.as_slice()].concat();
    fund(&sdk, &candidates, &funded, &funded);

    let (_, everything) = preflight(&wallet, &HostSigner::holding_every_key());
    assert!(everything.can_withdraw);
    assert_leaves_the_fee(&everything, 2, 2 * FUNDED);
    let amount = FUNDED + FUNDED / 2;
    let some = preflight_amount(&wallet, amount, &HostSigner::holding_every_key());
    assert!(some.can_withdraw);
    assert_eq!(some.estimated_fee, everything.estimated_fee);
    assert_eq!(some.input_count, 2);
    assert_eq!(some.max_withdrawable, everything.net_withdrawable);

    for take in [
        Take::Everything,
        Take::Amount(amount),
        Take::From(&funded, FUNDED / 2),
    ] {
        let wallet = wallet_over(sdk.clone(), p2pqkh_storing_persister());
        let signer = HostSigner::holding_every_key();
        let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
        assert_signed_and_sent(&withdraw(&wallet, take, &signer, &resolver));
        assert_eq!(resolver.asked(), 1);
        assert_eq!(signer.asked(), vec![hash_of(&classical[0])]);
    }
}

/// A `P2pkh` address the host holds no key of is left out of the withdrawal when the account has
/// `P2pqkh` addresses, so the preflight does not promise its credits.
#[test]
fn should_not_promise_credits_the_host_cannot_sign_for() {
    let sdk = sdk_at(SINCE);
    let wallet = wallet_over(sdk.clone(), p2pqkh_storing_persister());
    let own = own_addresses(&wallet);
    let classical = classical_addresses();
    let funded = [classical[0], own[0]];
    let candidates = [classical.as_slice(), own.as_slice()].concat();
    fund(&sdk, &candidates, &funded, &funded);
    fund(&sdk, &own, &own[..1], &own[..1]);

    let signer = HostSigner::default();
    let (_, everything) = preflight(&wallet, &signer);
    assert_leaves_the_fee(&everything, 1, FUNDED);
    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
    assert_signed_and_sent(&withdraw(&wallet, Take::Everything, &signer, &resolver));
    assert!(signer.asked().is_empty());
}

/// Nothing of the wallet's `P2pqkh` addresses is spent: the host's keychain is left alone.
#[test]
fn should_read_no_mnemonic_for_a_withdrawal_from_p2pkh_addresses_alone() {
    let classical = classical_addresses();
    let named = [classical[0]];

    // The host stores no `P2pqkh` addresses, so the wallet holds none.
    let sdk = sdk_at(SINCE);
    let wallet = wallet_over(sdk.clone(), noop_persister());
    fund(&sdk, &classical, &named, &named);
    let (_, everything) = preflight(&wallet, &HostSigner::default());
    assert_leaves_the_fee(&everything, 1, FUNDED);
    let amount = preflight_amount(&wallet, FUNDED / 2, &HostSigner::default());
    assert!(amount.can_withdraw);
    for take in [
        Take::Everything,
        Take::Amount(FUNDED / 2),
        Take::From(&named, FUNDED / 2),
    ] {
        let wallet = wallet_over(sdk.clone(), noop_persister());
        let signer = HostSigner::default();
        let resolver = CountingResolver::new(None);
        assert_signed_and_sent(&withdraw(&wallet, take, &signer, &resolver));
        assert_eq!(resolver.asked(), 0);
        assert_eq!(signer.asked(), vec![hash_of(&classical[0])]);
    }

    // The wallet holds some, and the withdrawal names none of them.
    let sdk = sdk_at(SINCE);
    let wallet = wallet_over(sdk.clone(), p2pqkh_storing_persister());
    fund(&sdk, &classical, &named, &named);
    let signer = HostSigner::default();
    let resolver = CountingResolver::new(None);
    let take = Take::From(&named, FUNDED / 2);
    assert_signed_and_sent(&withdraw(&wallet, take, &signer, &resolver));
    assert_eq!(resolver.asked(), 0);
}

/// Below the protocol version that has `P2pqkh` addresses none is counted, spent from or asked
/// about, and no mnemonic is read. The preflight and the withdrawal go on with the `P2pkh` ones.
#[test]
fn should_leave_p2pqkh_addresses_alone_below_protocol_version_16() {
    let classical = classical_addresses();
    let sdk = sdk_at(SINCE - 1);
    let wallet = wallet_over(sdk.clone(), p2pqkh_storing_persister());
    let own = own_addresses(&wallet);
    assert!(!own.is_empty());
    fund(&sdk, &classical, &classical[..1], &classical[..1]);

    // The signer answers that it holds no key, which neither the preflight nor the withdrawal
    // goes by here.
    let (_, everything) = preflight(&wallet, &HostSigner::default());
    assert!(everything.can_withdraw);
    assert_leaves_the_fee(&everything, 1, FUNDED);
    for take in [Take::Everything, Take::Amount(FUNDED / 2)] {
        let wallet = wallet_over(sdk.clone(), p2pqkh_storing_persister());
        let signer = HostSigner::default();
        let resolver = CountingResolver::new(None);
        assert_signed_and_sent(&withdraw(&wallet, take, &signer, &resolver));
        assert_eq!(resolver.asked(), 0);
        assert_eq!(signer.asked(), vec![hash_of(&classical[0])]);
    }

    let signer = HostSigner::holding_every_key();
    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
    let take = Take::From(&own[..1], FUNDED / 2);
    let refused = withdraw(&wallet, take, &signer, &resolver);
    assert_eq!(
        refused.code,
        PlatformWalletFFIResultCode::ErrorSdkPinnedBelowProtocolVersion
    );
    assert_not_sent(&refused, &signer, &resolver);
}

/// While the outcome of a withdrawal is not known, the next one from the account answers with the
/// code of a pending operation, as not sent, and the host is not asked to sign it.
#[test]
fn should_refuse_a_second_withdrawal_while_the_outcome_of_the_first_is_not_known() {
    let classical = classical_addresses();
    let sdk = sdk_at(SINCE);
    let wallet = wallet_over(sdk.clone(), p2pqkh_storing_persister());
    fund(&sdk, &classical, &classical[..1], &classical[..1]);
    let resolver = CountingResolver::new(None);
    let first = Take::From(&classical[..1], FUNDED / 2);
    assert_signed_and_sent(&withdraw(&wallet, first, &HostSigner::default(), &resolver));

    let signer = HostSigner::default();
    let second = Take::From(&classical[1..2], FUNDED / 2);
    let refused = withdraw(&wallet, second, &signer, &resolver);

    assert_eq!(
        refused.code,
        PlatformWalletFFIResultCode::ErrorPendingOperationInProgress,
        "{}",
        message(&refused)
    );
    assert_not_sent(&refused, &signer, &resolver);
}

/// Another withdrawal of the account is recorded, executes and is closed while the host looks up
/// the recovery phrase: this one was asked for before, so it is told and not paid as well.
#[test]
fn should_refuse_a_withdrawal_overtaken_while_the_mnemonic_was_read() {
    let sdk = sdk_at(SINCE);
    let wallet = wallet_over(sdk.clone(), p2pqkh_storing_persister());
    let own = own_addresses(&wallet)[5];
    expect_balances(&sdk, &[(own, FUNDED)]);
    let other = wallet.clone();
    let resolver =
        CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC)).meanwhile(move || {
            let begun = other
                .begin_withdrawal(
                    0,
                    InputSelection::Auto,
                    CoreScript::new_p2pkh([0x33; 20]),
                    CORE_FEE_PER_BYTE,
                    unsafe { parse_fee_strategy(std::ptr::null(), 0) },
                    None,
                )
                .expect("begun");
            runtime().block_on(begun.execute_for_test());
        });

    let signer = HostSigner::default();
    let take = Take::From(&[own], FUNDED / 2);
    let refused = withdraw(&wallet, take, &signer, &resolver);

    assert_overtaken(&refused, &signer, &resolver);
}

fn assert_not_sent(
    result: &PlatformWalletFFIResult,
    signer: &HostSigner,
    resolver: &CountingResolver,
) {
    assert_eq!(
        result.payment_delivery,
        PlatformWalletFFIPaymentDelivery::NotSent
    );
    assert_eq!(resolver.asked(), 0);
    assert!(signer.asked().is_empty());
}

/// A network that has not reached protocol version 16 is told apart from a pinned SDK: the host
/// can wait for the one and has to change the other.
#[test]
fn should_say_when_the_network_is_not_at_protocol_version_16_yet() {
    // Without proofs the mock does not ask for the version it was given.
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(dashcore::Network::Testnet)
        .with_proofs(false)
        .build()
        .expect("mock sdk");
    sdk.mock_verified_protocol_version(SINCE - 1)
        .expect("a mock SDK takes a verified version");
    let wallet = wallet_over(sdk, p2pqkh_storing_persister());
    let own = own_addresses(&wallet);

    let signer = HostSigner::holding_every_key();
    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
    let take = Take::From(&own[..1], FUNDED / 2);
    let refused = withdraw(&wallet, take, &signer, &resolver);
    assert_eq!(
        refused.code,
        PlatformWalletFFIResultCode::ErrorProtocolVersionNotActive
    );
    assert_not_sent(&refused, &signer, &resolver);
}

#[test]
fn should_refuse_an_address_the_wallet_does_not_hold_and_a_core_address_of_another_network() {
    let wallet = wallet_over(sdk_at(SINCE), p2pqkh_storing_persister());
    let signer = HostSigner::holding_every_key();
    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));

    let foreign = [PlatformAddress::P2pqkh([0x22; 32])];
    let take = Take::From(&foreign, FUNDED / 2);
    let refused = withdraw(&wallet, take, &signer, &resolver);
    assert_not_sent(&refused, &signer, &resolver);
    assert!(message(&refused).contains("is not a P2PQKH address this wallet holds"));

    let mainnet = "XpESxaUmonkq8RaLLp46Brx2K39ggQe226";
    let refused = withdraw_to(mainnet, &wallet, Take::Everything, &signer, &resolver);
    assert_eq!(
        refused.code,
        PlatformWalletFFIResultCode::ErrorInvalidNetwork
    );
    assert_eq!(resolver.asked(), 0);
}

/// A mnemonic the host cannot give, and one of another wallet, stop the withdrawal before
/// anything is asked of the network or sent.
#[test]
fn should_refuse_a_missing_mnemonic_and_one_of_another_wallet() {
    const OTHER: &str =
        "legal winner thank year wave sausage worth useful legal winner thank yellow";
    let wallet = wallet_over(sdk_at(SINCE), p2pqkh_storing_persister());
    for (phrase, delivery) in [
        (None, PlatformWalletFFIPaymentDelivery::Unknown),
        (Some(OTHER), PlatformWalletFFIPaymentDelivery::NotSent),
    ] {
        let signer = HostSigner::holding_every_key();
        let resolver = CountingResolver::new(phrase);
        let result = withdraw(&wallet, Take::Everything, &signer, &resolver);
        assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(result.payment_delivery, delivery);
        assert!(!message(&result).contains("GetAddressesInfosRequest"));
        assert_eq!(resolver.asked(), 1);
        assert!(signer.asked().is_empty());
    }
}

/// Malformed arguments are refused before the mnemonic is read.
#[test]
fn should_refuse_malformed_arguments_before_the_mnemonic_is_read() {
    let wallet = wallet_over(sdk_at(SINCE), p2pqkh_storing_persister());
    let own = own_addresses(&wallet)[0].to_bytes();
    let core_address = CString::new(TESTNET_ADDRESS).expect("no interior NUL");
    let handle = PLATFORM_ADDRESS_WALLET_STORAGE.insert(wallet.clone());
    let host = HostSigner::default();
    let signer = host.handle();
    let counting = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
    let resolver = counting.handle();
    let call = |input_type,
                inputs: &[PlatformAddressDestinationCreditFFI],
                core_address: *const c_char,
                signer: *mut SignerHandle,
                resolver: *mut MnemonicResolverHandle| {
        let mut changeset = PlatformAddressChangeSetFFI::empty();
        unsafe {
            platform_address_wallet_withdraw_to_address_with_mnemonic_resolver(
                handle,
                0,
                input_type,
                inputs.as_ptr(),
                inputs.len(),
                core_address,
                CORE_FEE_PER_BYTE,
                std::ptr::null(),
                0,
                signer,
                resolver,
                &mut changeset,
            )
        }
    };
    let to = core_address.as_ptr();
    let null = std::ptr::null_mut();
    let invalid = PlatformWalletFFIResultCode::ErrorInvalidParameter;
    let explicit = InputSelectionType::Explicit;
    for (result, code) in [
        (
            call(explicit, &[input(&own[..32], 1)], to, signer, resolver),
            invalid,
        ),
        (
            call(
                explicit,
                &[input(&own, 1), input(&own, 1)],
                to,
                signer,
                resolver,
            ),
            invalid,
        ),
        (
            call(
                InputSelectionType::ExplicitWithNonces,
                &[input(&own, 1)],
                to,
                signer,
                resolver,
            ),
            invalid,
        ),
        (
            call(
                explicit,
                &[input(&own, 1)],
                std::ptr::null(),
                signer,
                resolver,
            ),
            PlatformWalletFFIResultCode::ErrorNullPointer,
        ),
        (
            call(
                explicit,
                &[input(&own, 1)],
                to,
                std::ptr::null_mut(),
                resolver,
            ),
            PlatformWalletFFIResultCode::ErrorNullPointer,
        ),
        (
            call(explicit, &[input(&own, 1)], to, signer, null),
            PlatformWalletFFIResultCode::ErrorNullPointer,
        ),
    ] {
        assert_eq!(result.code, code, "{}", message(&result));
    }
    assert_eq!(counting.asked(), 0);

    PLATFORM_ADDRESS_WALLET_STORAGE.remove(handle);
    unsafe {
        rs_sdk_ffi::dash_sdk_signer_destroy(signer);
        rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver);
    }
}

/// A preflight that cannot be made is an error and leaves `out` as it was.
#[test]
fn should_leave_the_preflight_untouched_when_the_call_cannot_be_made() {
    let host = HostSigner::default();
    let signer = host.handle();
    let call = |signer| {
        let mut out = WithdrawalPreflightFFI {
            can_withdraw: true,
            net_withdrawable: 3,
            estimated_fee: 4,
        };
        let result = unsafe {
            platform_address_wallet_preflight_withdrawal_with_p2pqkh(
                Handle::MAX,
                0,
                CORE_FEE_PER_BYTE,
                signer,
                &mut out,
            )
        };
        assert!(out.can_withdraw);
        assert_eq!((out.net_withdrawable, out.estimated_fee), (3, 4));
        result.code
    };
    assert_eq!(
        call(std::ptr::null_mut()),
        PlatformWalletFFIResultCode::ErrorNullPointer
    );
    assert_eq!(call(signer), PlatformWalletFFIResultCode::NotFound);
    assert_eq!(
        crate::runtime::runtime().block_on(async { call(signer) }),
        PlatformWalletFFIResultCode::ErrorWalletOperation
    );
    unsafe { rs_sdk_ffi::dash_sdk_signer_destroy(signer) };
}

/// A panic in the planner comes back as a failed read that leaves `out` as it was, instead of
/// crossing the C ABI.
#[test]
fn should_report_a_panic_in_a_preflight_as_a_failed_read() {
    let wallet = wallet_over(sdk_at(SINCE), p2pqkh_storing_persister());
    let handle = PLATFORM_ADDRESS_WALLET_STORAGE.insert(wallet.clone());
    let host = HostSigner::default();
    let signer = host.handle();
    let mut everything = WithdrawalPreflightFFI {
        can_withdraw: true,
        net_withdrawable: 3,
        estimated_fee: 4,
    };
    let mut amount = WithdrawalAmountPreflightFFI {
        can_withdraw: true,
        amount: 5,
        estimated_fee: 6,
        input_count: 7,
        min_withdrawable: 8,
        max_withdrawable: 9,
    };
    let results = unsafe {
        PANIC_ON_NEXT_USE.with(|panic| panic.set(true));
        let first = platform_address_wallet_preflight_withdrawal_with_p2pqkh(
            handle,
            0,
            CORE_FEE_PER_BYTE,
            signer,
            &mut everything,
        );
        PANIC_ON_NEXT_USE.with(|panic| panic.set(true));
        let second = platform_address_wallet_preflight_withdrawal_amount_with_p2pqkh(
            handle,
            0,
            FUNDED,
            CORE_FEE_PER_BYTE,
            signer,
            &mut amount,
        );
        [first, second]
    };
    PLATFORM_ADDRESS_WALLET_STORAGE.remove(handle);
    unsafe { rs_sdk_ffi::dash_sdk_signer_destroy(signer) };
    for result in &results {
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
        let message = message(result);
        assert!(message.contains("Nothing was signed or sent"), "{message}");
    }
    assert!(everything.can_withdraw && amount.can_withdraw);
    assert_eq!(
        (everything.net_withdrawable, everything.estimated_fee),
        (3, 4)
    );
    assert_eq!((amount.amount, amount.input_count), (5, 7));
}

/// A panic in a withdrawal may have come after the broadcast, and the code says so.
#[test]
fn should_report_a_panic_in_a_withdrawal_as_possibly_sent() {
    let wallet = wallet_over(sdk_at(SINCE), p2pqkh_storing_persister());
    let host = HostSigner::default();
    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
    for take in [Take::Everything, Take::Amount(FUNDED)] {
        PANIC_ON_NEXT_USE.with(|panic| panic.set(true));
        let result = withdraw(&wallet, take, &host, &resolver);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed
        );
    }
    assert!(host.asked().is_empty());
}
