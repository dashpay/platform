//! The top-up whose inputs the wallet chooses among the addresses of both
//! kinds: its argument guards, when the mnemonic is read, and who signs.

use std::ptr::NonNull;
use std::sync::Arc;

use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::{Identity, IdentityV0};
use dpp::prelude::Identifier;
use dpp::version::PlatformVersion;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use platform_wallet::test_support::TEST_PLATFORM_WALLET_MNEMONIC;
use platform_wallet::{seed_for_mnemonic, PlatformWallet};
use rs_sdk_ffi::{MnemonicResolverHandle, SignerHandle};

use super::platform_wallet_top_up_identity_from_account_addresses_with_mnemonic_resolver;
use crate::error::{
    PlatformWalletFFIPaymentDelivery, PlatformWalletFFIResult, PlatformWalletFFIResultCode,
};
use crate::handle::{Handle, PLATFORM_WALLET_STORAGE};
use crate::runtime::{runtime, PANIC_ON_NEXT_USE};
use crate::test_fixtures::{
    assert_overtaken, expect_balances, message, mock_manager_over, p2pqkh_storing_persister,
    CountingResolver, HostSigner,
};

const IDENTITY: [u8; 32] = [9; 32];
const UNTOUCHED: u64 = 0xDEAD;
const FUNDED: Credits = 50_000_000_000;
const AMOUNT: Credits = 100_000_000;
const RESERVE: Credits = 50_000_000;

/// The first protocol version with `P2pqkh` addresses.
const SINCE: u32 = 16;

/// A mock SDK that speaks `version` on a network proven to run it and knows
/// the identity [`IDENTITY`].
fn sdk_at(version: u32) -> dash_sdk::Sdk {
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(dashcore::Network::Testnet)
        .with_version(PlatformVersion::get(version).expect("a known version"))
        .build()
        .expect("mock sdk");
    sdk.mock_verified_protocol_version(version)
        .expect("a mock SDK takes a verified version");
    let identity = Identity::V0(IdentityV0 {
        id: Identifier::from(IDENTITY),
        public_keys: Default::default(),
        balance: 123_000,
        revision: 0,
    });
    runtime()
        .block_on(
            sdk.mock()
                .expect_fetch::<Identity, _>(Identifier::from(IDENTITY), Some(identity)),
        )
        .expect("the fetch expectation");
    sdk
}

/// A wallet of the test mnemonic over `sdk`, on a host that stores its
/// `P2pqkh` addresses.
fn wallet_over(sdk: dash_sdk::Sdk) -> Arc<PlatformWallet> {
    let manager = mock_manager_over(sdk, p2pqkh_storing_persister());
    let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").expect("the seed");
    runtime()
        .block_on(manager.create_wallet_from_seed_bytes(
            dashcore::Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        ))
        .expect("create wallet")
}

fn top_up(
    wallet: &Arc<PlatformWallet>,
    signer: &HostSigner,
    resolver: &CountingResolver,
) -> (PlatformWalletFFIResult, u64) {
    let handle = PLATFORM_WALLET_STORAGE.insert(Arc::clone(wallet));
    let signer = signer.handle();
    let resolver = resolver.handle();
    let mut balance = UNTOUCHED;
    let result = unsafe {
        platform_wallet_top_up_identity_from_account_addresses_with_mnemonic_resolver(
            handle,
            &IDENTITY,
            0,
            AMOUNT,
            RESERVE,
            signer,
            resolver,
            &mut balance,
        )
    };
    let _ = PLATFORM_WALLET_STORAGE.remove(handle);
    unsafe {
        rs_sdk_ffi::dash_sdk_signer_destroy(signer);
        rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver);
    }
    (result, balance)
}

/// The `P2pkh` addresses a top-up of the test wallet chooses among: those a
/// host signer is asked about.
fn classical_addresses() -> Vec<PlatformAddress> {
    let wallet = wallet_over(sdk_at(SINCE));
    let signer = HostSigner::holding_every_key();
    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
    // The mock SDK answers no balance request: the top-up ends once it has
    // its candidates.
    let (result, _) = top_up(&wallet, &signer, &resolver);
    assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
    let addresses: Vec<_> = signer
        .offered()
        .into_iter()
        .filter_map(|hash| Some(PlatformAddress::P2pkh(hash.try_into().ok()?)))
        .collect();
    assert!(!addresses.is_empty(), "{}", message(&result));
    addresses
}

fn own_addresses(wallet: &PlatformWallet) -> Vec<PlatformAddress> {
    let own = wallet.platform().p2pqkh_addresses();
    own.iter().map(|record| record.address()).collect()
}

/// `sdk` answers the lookup of all `candidates`, of which `funded` hold
/// [`FUNDED`] each, and the nonce lookup of `funded`.
fn fund(sdk: &dash_sdk::Sdk, candidates: &[PlatformAddress], funded: &[PlatformAddress]) {
    let balances: Vec<_> = candidates
        .iter()
        .map(|address| (*address, if funded.contains(address) { FUNDED } else { 0 }))
        .collect();
    expect_balances(sdk, &balances);
    let spent: Vec<_> = funded.iter().map(|address| (*address, FUNDED)).collect();
    expect_balances(sdk, &spent);
}

/// The mock SDK answers the lookups and not the wait for the result, so a
/// top-up that was signed for every input and broadcast ends with its
/// outcome unconfirmed.
fn assert_signed_and_broadcast(result: &PlatformWalletFFIResult) {
    let message = message(result);
    assert_eq!(
        result.code,
        PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed,
        "{message}"
    );
    assert!(
        message.contains("WaitForStateTransitionResultRequest"),
        "{message}"
    );
}

fn hash_of(address: &PlatformAddress) -> Vec<u8> {
    address.to_bytes()[1..].to_vec()
}

fn dangling<T>() -> *mut T {
    NonNull::<T>::dangling().as_ptr()
}

#[test]
fn should_refuse_null_pointers() {
    let id = IDENTITY;
    let mut balance = UNTOUCHED;
    let signer = dangling::<SignerHandle>;
    let resolver = dangling::<MnemonicResolverHandle>;
    let top_up = platform_wallet_top_up_identity_from_account_addresses_with_mnemonic_resolver;
    let calls = [
        unsafe {
            top_up(
                0,
                std::ptr::null(),
                0,
                AMOUNT,
                RESERVE,
                signer(),
                resolver(),
                &mut balance,
            )
        },
        unsafe {
            top_up(
                0,
                &id,
                0,
                AMOUNT,
                RESERVE,
                std::ptr::null_mut(),
                resolver(),
                &mut balance,
            )
        },
        unsafe {
            top_up(
                0,
                &id,
                0,
                AMOUNT,
                RESERVE,
                signer(),
                std::ptr::null_mut(),
                &mut balance,
            )
        },
        unsafe {
            top_up(
                0,
                &id,
                0,
                AMOUNT,
                RESERVE,
                signer(),
                resolver(),
                std::ptr::null_mut(),
            )
        },
    ];
    for result in calls {
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }
    assert_eq!(balance, UNTOUCHED);
}

/// A handle the registry does not know is refused before the mnemonic is
/// read or the signer asked.
#[test]
fn should_refuse_an_unknown_wallet_handle_before_the_mnemonic_is_read() {
    let signer = HostSigner::holding_every_key();
    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
    let (signer_handle, resolver_handle) = (signer.handle(), resolver.handle());
    let mut balance = UNTOUCHED;
    let unknown: Handle = u64::MAX;
    let result = unsafe {
        platform_wallet_top_up_identity_from_account_addresses_with_mnemonic_resolver(
            unknown,
            &IDENTITY,
            0,
            AMOUNT,
            RESERVE,
            signer_handle,
            resolver_handle,
            &mut balance,
        )
    };
    unsafe {
        rs_sdk_ffi::dash_sdk_signer_destroy(signer_handle);
        rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver_handle);
    }
    assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
    assert_eq!(resolver.asked(), 0);
    assert!(signer.offered().is_empty());
    assert_eq!(balance, UNTOUCHED);
}

/// Credits at a `P2pqkh` address alone: the mnemonic is read once, the input
/// is signed for from the seed, and the host's signer signs nothing.
#[test]
fn should_top_up_from_a_p2pqkh_address_with_a_key_from_the_seed() {
    let classical = classical_addresses();
    let sdk = sdk_at(SINCE);
    let wallet = wallet_over(sdk.clone());
    let own = own_addresses(&wallet);
    let candidates: Vec<_> = classical.iter().chain(&own).copied().collect();
    fund(&sdk, &candidates, &own[5..6]);
    let signer = HostSigner::holding_every_key();
    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));

    let (result, balance) = top_up(&wallet, &signer, &resolver);

    assert_signed_and_broadcast(&result);
    assert_eq!(resolver.asked(), 1);
    assert!(signer.asked().is_empty());
    assert_eq!(balance, UNTOUCHED);
}

/// Another top-up of the identity is recorded, executes and is closed while
/// the host looks up the recovery phrase: this one was asked for before, so it
/// is told and not paid as well.
#[test]
fn should_refuse_a_top_up_overtaken_while_the_mnemonic_was_read() {
    let classical = classical_addresses();
    let sdk = sdk_at(SINCE);
    let wallet = wallet_over(sdk.clone());
    let own = own_addresses(&wallet);
    let candidates: Vec<_> = classical.iter().chain(&own).copied().collect();
    fund(&sdk, &candidates, &own[5..6]);
    let signer = HostSigner::holding_every_key();
    let other = Arc::clone(&wallet);
    let resolver =
        CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC)).meanwhile(move || {
            let begun = other
                .begin_top_up_from_account_addresses(
                    &Identifier::from(IDENTITY),
                    0,
                    AMOUNT,
                    Some(RESERVE),
                )
                .expect("begun");
            runtime().block_on(begun.execute_for_test());
        });

    let (refused, balance) = top_up(&wallet, &signer, &resolver);

    assert_overtaken(&refused, &signer, &resolver);
    assert_eq!(balance, UNTOUCHED);
}

/// Credits at an address of each kind, neither enough alone: the host signs
/// for the `P2pkh` input, the seed for the `P2pqkh` one.
#[test]
fn should_top_up_from_addresses_of_both_kinds() {
    let classical = classical_addresses();
    let sdk = sdk_at(SINCE);
    let wallet = wallet_over(sdk.clone());
    let own = own_addresses(&wallet);
    let candidates: Vec<_> = classical.iter().chain(&own).copied().collect();
    let funded = [classical[0], own[0]];
    let half = AMOUNT / 2 + RESERVE;
    let balances: Vec<_> = candidates
        .iter()
        .map(|address| (*address, if funded.contains(address) { half } else { 0 }))
        .collect();
    expect_balances(&sdk, &balances);
    expect_balances(&sdk, &funded.map(|address| (address, half)));
    let signer = HostSigner::holding_every_key();
    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));

    let (result, _) = top_up(&wallet, &signer, &resolver);

    assert_signed_and_broadcast(&result);
    assert_eq!(resolver.asked(), 1);
    assert_eq!(signer.asked(), vec![hash_of(&classical[0])]);
}

/// Below the protocol version that has `P2pqkh` addresses none is a
/// candidate and no mnemonic is read: the top-up goes on with the `P2pkh`
/// addresses the host signs for.
#[test]
fn should_read_no_mnemonic_below_protocol_version_16() {
    let classical = classical_addresses();
    let sdk = sdk_at(SINCE - 1);
    let wallet = wallet_over(sdk.clone());
    assert!(!own_addresses(&wallet).is_empty());
    fund(&sdk, &classical, &classical[..1]);
    let signer = HostSigner::holding_every_key();
    let resolver = CountingResolver::new(None);

    let (result, _) = top_up(&wallet, &signer, &resolver);

    assert_signed_and_broadcast(&result);
    assert_eq!(resolver.asked(), 0);
    assert_eq!(signer.asked(), vec![hash_of(&classical[0])]);
}

/// A mnemonic the host cannot give, and one of another wallet, stop the
/// top-up before anything is asked of the network or signed.
#[test]
fn should_refuse_a_missing_mnemonic_and_one_of_another_wallet() {
    const OTHER: &str =
        "legal winner thank year wave sausage worth useful legal winner thank yellow";
    let wallet = wallet_over(sdk_at(SINCE));
    for (phrase, delivery) in [
        (None, PlatformWalletFFIPaymentDelivery::Unknown),
        (Some(OTHER), PlatformWalletFFIPaymentDelivery::NotSent),
    ] {
        let signer = HostSigner::holding_every_key();
        let resolver = CountingResolver::new(phrase);
        let (result, balance) = top_up(&wallet, &signer, &resolver);
        assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(result.payment_delivery, delivery);
        assert!(!message(&result).contains("GetAddressesInfosRequest"));
        assert_eq!(resolver.asked(), 1);
        assert!(signer.asked().is_empty());
        assert_eq!(balance, UNTOUCHED);
    }
}

/// An account that cannot fund the amount is refused as not sent, with
/// nothing signed.
#[test]
fn should_refuse_a_top_up_the_account_cannot_fund_as_not_sent() {
    let classical = classical_addresses();
    let sdk = sdk_at(SINCE);
    let wallet = wallet_over(sdk.clone());
    let own = own_addresses(&wallet);
    let candidates: Vec<_> = classical.iter().chain(&own).copied().collect();
    let balances: Vec<_> = candidates.iter().map(|address| (*address, 0)).collect();
    expect_balances(&sdk, &balances);
    let signer = HostSigner::holding_every_key();
    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));

    let (result, balance) = top_up(&wallet, &signer, &resolver);

    assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
    assert_eq!(
        result.payment_delivery,
        PlatformWalletFFIPaymentDelivery::NotSent
    );
    assert!(signer.asked().is_empty());
    assert_eq!(balance, UNTOUCHED);
}

/// A panic may have come after the broadcast, and the code says so.
#[test]
fn should_report_a_panic_as_possibly_sent() {
    let wallet = wallet_over(sdk_at(SINCE));
    let signer = HostSigner::default();
    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
    PANIC_ON_NEXT_USE.with(|panic| panic.set(true));

    let (result, balance) = top_up(&wallet, &signer, &resolver);

    assert_eq!(
        result.code,
        PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed
    );
    assert!(signer.asked().is_empty());
    assert_eq!(balance, UNTOUCHED);
}
