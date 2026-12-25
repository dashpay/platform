//! The registration whose inputs the wallet chooses among the addresses of
//! both kinds: its argument guards, when the mnemonic is read, and who signs.

use std::ffi::CString;
use std::ptr::{self, NonNull};
use std::sync::Arc;

use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::contract_bounds::ContractBounds;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::IdentityPublicKey;
use dpp::version::PlatformVersion;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use platform_wallet::test_support::TEST_PLATFORM_WALLET_MNEMONIC;
use platform_wallet::{new_identity_keys, seed_for_mnemonic, PlatformWallet};
use rs_sdk_ffi::{MnemonicResolverHandle, SignerHandle};

use super::platform_wallet_register_identity_from_account_addresses_with_mnemonic_resolver;
use crate::error::{
    PlatformWalletFFIPaymentDelivery, PlatformWalletFFIResult, PlatformWalletFFIResultCode,
};
use crate::handle::{Handle, NULL_HANDLE, PLATFORM_WALLET_STORAGE};
use crate::identity_registration_with_signer::IdentityPubkeyFFI;
use crate::runtime::{runtime, PANIC_ON_NEXT_USE};
use crate::test_fixtures::{
    expect_balances, message, mock_manager_over, p2pqkh_storing_persister, CountingResolver,
    HostSigner,
};

const UNTOUCHED: [u8; 32] = [0xDE; 32];
const FUNDED: Credits = 50_000_000_000;
const AMOUNT: Credits = 20_000_000_000;

/// Less than [`AMOUNT`], and two of them more than it with the fee.
const PART: Credits = 12_000_000_000;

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

/// The keys a new identity of the test wallet registers at `version`, as the
/// rows a host hands over; it owns what the rows point at.
struct KeyRows {
    keys: Vec<IdentityPublicKey>,
    bounds: Vec<Option<([u8; 32], CString)>>,
}

impl KeyRows {
    fn at(version: u32) -> Self {
        let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").expect("the seed");
        let keys: Vec<_> = new_identity_keys(&seed, dashcore::Network::Testnet, 0, version)
            .expect("the keys of a new identity")
            .keys
            .into_iter()
            .map(|key| key.key)
            .collect();
        let bounds = keys
            .iter()
            .map(|key| match key.contract_bounds() {
                None => None,
                Some(ContractBounds::SingleContractDocumentType {
                    id,
                    document_type_name,
                }) => Some((
                    id.to_buffer(),
                    CString::new(document_type_name.as_str()).expect("no NUL"),
                )),
                Some(other) => panic!("a new identity's key is bound to {other:?}"),
            })
            .collect();
        Self { keys, bounds }
    }

    fn rows(&self) -> Vec<IdentityPubkeyFFI> {
        self.keys
            .iter()
            .zip(&self.bounds)
            .map(|(key, bounds)| IdentityPubkeyFFI {
                key_id: key.id(),
                key_type: key.key_type() as u8,
                purpose: key.purpose() as u8,
                security_level: key.security_level() as u8,
                pubkey_bytes: key.data().as_slice().as_ptr(),
                pubkey_len: key.data().len(),
                read_only: key.read_only(),
                contract_bounds_kind: if bounds.is_some() { 2 } else { 0 },
                contract_bounds_id: bounds.as_ref().map_or(ptr::null(), |(id, _)| id.as_ptr()),
                contract_bounds_document_type: bounds
                    .as_ref()
                    .map_or(ptr::null(), |(_, name)| name.as_ptr()),
                has_total_budget: false,
                total_budget: 0,
                has_expires_at: false,
                expires_at: 0,
            })
            .collect()
    }
}

struct Registered {
    result: PlatformWalletFFIResult,
    id: [u8; 32],
    handle: Handle,
}

impl Registered {
    fn assert_outputs_untouched(&self) {
        assert_eq!(self.id, UNTOUCHED);
        assert_eq!(self.handle, NULL_HANDLE);
    }
}

/// Registers the identity at index 0 of `wallet`, with the keys of `version`,
/// from account 0 for [`AMOUNT`], `signer` in both signing roles.
fn register(
    wallet: &Arc<PlatformWallet>,
    version: u32,
    signer: &HostSigner,
    resolver: &CountingResolver,
) -> Registered {
    let keys = KeyRows::at(version);
    let rows = keys.rows();
    let handle = PLATFORM_WALLET_STORAGE.insert(Arc::clone(wallet));
    let signer = signer.handle();
    let resolver = resolver.handle();
    let mut id = UNTOUCHED;
    let mut identity = NULL_HANDLE;
    let result = unsafe {
        platform_wallet_register_identity_from_account_addresses_with_mnemonic_resolver(
            handle,
            0,
            rows.as_ptr(),
            rows.len(),
            signer,
            signer,
            resolver,
            0,
            AMOUNT,
            &mut id,
            &mut identity,
        )
    };
    let _ = PLATFORM_WALLET_STORAGE.remove(handle);
    unsafe {
        rs_sdk_ffi::dash_sdk_signer_destroy(signer);
        rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver);
    }
    Registered {
        result,
        id,
        handle: identity,
    }
}

/// The `P2pkh` addresses a registration of the test wallet chooses among:
/// those a host signer is asked about.
fn classical_addresses() -> Vec<PlatformAddress> {
    let wallet = wallet_over(sdk_at(SINCE));
    let signer = HostSigner::holding_every_key();
    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
    // The mock SDK answers no balance request: the registration ends once it
    // has its candidates.
    let registered = register(&wallet, SINCE, &signer, &resolver);
    assert_ne!(registered.result.code, PlatformWalletFFIResultCode::Success);
    let addresses: Vec<_> = signer
        .offered()
        .into_iter()
        .filter_map(|hash| Some(PlatformAddress::P2pkh(hash.try_into().ok()?)))
        .collect();
    assert!(!addresses.is_empty(), "{}", message(&registered.result));
    addresses
}

fn own_addresses(wallet: &PlatformWallet) -> Vec<PlatformAddress> {
    let own = wallet.platform().p2pqkh_addresses();
    own.iter().map(|record| record.address()).collect()
}

/// `sdk` answers the lookup of all `candidates`, of which `funded` hold
/// `balance` each, and the nonce lookup of `funded`.
fn fund(
    sdk: &dash_sdk::Sdk,
    candidates: &[PlatformAddress],
    funded: &[PlatformAddress],
    balance: Credits,
) {
    let balances: Vec<_> = candidates
        .iter()
        .map(|address| (*address, if funded.contains(address) { balance } else { 0 }))
        .collect();
    expect_balances(sdk, &balances);
    let spent: Vec<_> = funded.iter().map(|address| (*address, balance)).collect();
    expect_balances(sdk, &spent);
}

/// The mock SDK answers the lookups and no broadcast, so a registration
/// that was signed for every input and key ends at the broadcast.
fn assert_signed_and_handed_to_the_broadcast(registered: &Registered) {
    let message = message(&registered.result);
    assert_ne!(
        registered.result.code,
        PlatformWalletFFIResultCode::Success,
        "{message}"
    );
    assert!(
        message.contains("BroadcastStateTransitionRequest"),
        "{message}"
    );
    registered.assert_outputs_untouched();
}

/// The hashes of the `P2pkh` addresses the host signer signed for: an
/// identity key is asked for by its public key, which is longer.
fn addresses_signed_for(signer: &HostSigner) -> Vec<Vec<u8>> {
    signer
        .asked()
        .into_iter()
        .filter(|asked| asked.len() == 20)
        .collect()
}

fn hash_of(address: &PlatformAddress) -> Vec<u8> {
    address.to_bytes()[1..].to_vec()
}

fn dangling<T>() -> *mut T {
    NonNull::<T>::dangling().as_ptr()
}

#[test]
fn should_refuse_null_pointers() {
    let keys = KeyRows::at(SINCE);
    let rows = keys.rows();
    let mut id = UNTOUCHED;
    let mut identity = NULL_HANDLE;
    let signer = dangling::<SignerHandle>;
    let resolver = dangling::<MnemonicResolverHandle>;
    let register = platform_wallet_register_identity_from_account_addresses_with_mnemonic_resolver;
    let calls = [
        unsafe {
            register(
                0,
                0,
                ptr::null(),
                rows.len(),
                signer(),
                signer(),
                resolver(),
                0,
                AMOUNT,
                &mut id,
                &mut identity,
            )
        },
        unsafe {
            register(
                0,
                0,
                rows.as_ptr(),
                rows.len(),
                ptr::null_mut(),
                signer(),
                resolver(),
                0,
                AMOUNT,
                &mut id,
                &mut identity,
            )
        },
        unsafe {
            register(
                0,
                0,
                rows.as_ptr(),
                rows.len(),
                signer(),
                ptr::null_mut(),
                resolver(),
                0,
                AMOUNT,
                &mut id,
                &mut identity,
            )
        },
        unsafe {
            register(
                0,
                0,
                rows.as_ptr(),
                rows.len(),
                signer(),
                signer(),
                ptr::null_mut(),
                0,
                AMOUNT,
                &mut id,
                &mut identity,
            )
        },
        unsafe {
            register(
                0,
                0,
                rows.as_ptr(),
                rows.len(),
                signer(),
                signer(),
                resolver(),
                0,
                AMOUNT,
                ptr::null_mut(),
                &mut identity,
            )
        },
        unsafe {
            register(
                0,
                0,
                rows.as_ptr(),
                rows.len(),
                signer(),
                signer(),
                resolver(),
                0,
                AMOUNT,
                &mut id,
                ptr::null_mut(),
            )
        },
    ];
    for result in calls {
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }
    assert_eq!(id, UNTOUCHED);
    assert_eq!(identity, NULL_HANDLE);
}

/// No key row, a malformed one and a handle the registry does not know are
/// refused before the mnemonic is read or the signer asked.
#[test]
fn should_refuse_bad_arguments_before_the_mnemonic_is_read() {
    let keys = KeyRows::at(SINCE);
    let rows = keys.rows();
    let mut malformed = keys.rows();
    malformed[0].key_type = u8::MAX;
    let wallet = wallet_over(sdk_at(SINCE));
    let known = PLATFORM_WALLET_STORAGE.insert(Arc::clone(&wallet));
    let unknown: Handle = u64::MAX;
    for (handle, rows, count, code) in [
        (
            known,
            &rows,
            0,
            Some(PlatformWalletFFIResultCode::ErrorInvalidParameter),
        ),
        (
            known,
            &malformed,
            malformed.len(),
            Some(PlatformWalletFFIResultCode::ErrorInvalidParameter),
        ),
        (unknown, &rows, rows.len(), None),
    ] {
        let signer = HostSigner::holding_every_key();
        let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
        let (signer_handle, resolver_handle) = (signer.handle(), resolver.handle());
        let mut id = UNTOUCHED;
        let mut identity = NULL_HANDLE;
        let result = unsafe {
            platform_wallet_register_identity_from_account_addresses_with_mnemonic_resolver(
                handle,
                0,
                rows.as_ptr(),
                count,
                signer_handle,
                signer_handle,
                resolver_handle,
                0,
                AMOUNT,
                &mut id,
                &mut identity,
            )
        };
        unsafe {
            rs_sdk_ffi::dash_sdk_signer_destroy(signer_handle);
            rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver_handle);
        }
        assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
        if let Some(code) = code {
            assert_eq!(result.code, code, "{}", message(&result));
        }
        assert_eq!(resolver.asked(), 0);
        assert!(signer.offered().is_empty());
        assert!(signer.asked().is_empty());
        assert_eq!(id, UNTOUCHED);
        assert_eq!(identity, NULL_HANDLE);
    }
    let _ = PLATFORM_WALLET_STORAGE.remove(known);
}

/// Credits at a `P2pqkh` address alone: the mnemonic is read once, the input
/// is signed for from the seed, and the host's signer signs for no address.
#[test]
fn should_register_from_a_p2pqkh_address_with_a_key_from_the_seed() {
    let classical = classical_addresses();
    let sdk = sdk_at(SINCE);
    let wallet = wallet_over(sdk.clone());
    let own = own_addresses(&wallet);
    let candidates: Vec<_> = classical.iter().chain(&own).copied().collect();
    fund(&sdk, &candidates, &own[5..6], FUNDED);
    let signer = HostSigner::holding_every_key();
    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));

    let registered = register(&wallet, SINCE, &signer, &resolver);

    assert_signed_and_handed_to_the_broadcast(&registered);
    assert_eq!(resolver.asked(), 1);
    assert!(addresses_signed_for(&signer).is_empty());
}

/// Credits at an address of each kind, neither enough alone: the host signs
/// for the `P2pkh` input, the seed for the `P2pqkh` one.
#[test]
fn should_register_from_addresses_of_both_kinds() {
    let classical = classical_addresses();
    let sdk = sdk_at(SINCE);
    let wallet = wallet_over(sdk.clone());
    let own = own_addresses(&wallet);
    let candidates: Vec<_> = classical.iter().chain(&own).copied().collect();
    fund(&sdk, &candidates, &[classical[0], own[0]], PART);
    let signer = HostSigner::holding_every_key();
    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));

    let registered = register(&wallet, SINCE, &signer, &resolver);

    assert_signed_and_handed_to_the_broadcast(&registered);
    assert_eq!(resolver.asked(), 1);
    assert_eq!(addresses_signed_for(&signer), vec![hash_of(&classical[0])]);
}

/// Below the protocol version that has `P2pqkh` addresses none is a
/// candidate and no mnemonic is read: the registration goes on with the
/// `P2pkh` addresses the host signs for.
#[test]
fn should_read_no_mnemonic_below_protocol_version_16() {
    let classical = classical_addresses();
    let sdk = sdk_at(SINCE - 1);
    let wallet = wallet_over(sdk.clone());
    assert!(!own_addresses(&wallet).is_empty());
    fund(&sdk, &classical, &classical[..1], FUNDED);
    let signer = HostSigner::holding_every_key();
    let resolver = CountingResolver::new(None);

    let registered = register(&wallet, SINCE - 1, &signer, &resolver);

    assert_signed_and_handed_to_the_broadcast(&registered);
    assert_eq!(resolver.asked(), 0);
    assert_eq!(addresses_signed_for(&signer), vec![hash_of(&classical[0])]);
}

/// A mnemonic the host cannot give, and one of another wallet, stop the
/// registration before anything is asked of the network or signed.
#[test]
fn should_refuse_a_missing_mnemonic_and_one_of_another_wallet() {
    const OTHER: &str =
        "legal winner thank year wave sausage worth useful legal winner thank yellow";
    let wallet = wallet_over(sdk_at(SINCE));
    for (phrase, code, delivery) in [
        (
            None,
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            PlatformWalletFFIPaymentDelivery::Unknown,
        ),
        (
            Some(OTHER),
            PlatformWalletFFIResultCode::ErrorUnknown,
            PlatformWalletFFIPaymentDelivery::NotSent,
        ),
    ] {
        let signer = HostSigner::holding_every_key();
        let resolver = CountingResolver::new(phrase);
        let registered = register(&wallet, SINCE, &signer, &resolver);
        let result = &registered.result;
        assert_eq!(result.code, code, "{}", message(result));
        assert_eq!(result.payment_delivery, delivery);
        assert!(!message(result).contains("GetAddressesInfosRequest"));
        assert_eq!(resolver.asked(), 1);
        assert!(signer.asked().is_empty());
        registered.assert_outputs_untouched();
    }
}

/// An account that cannot fund the amount is refused as not sent, with
/// nothing signed.
#[test]
fn should_refuse_a_registration_the_account_cannot_fund_as_not_sent() {
    let classical = classical_addresses();
    let sdk = sdk_at(SINCE);
    let wallet = wallet_over(sdk.clone());
    let own = own_addresses(&wallet);
    let candidates: Vec<_> = classical.iter().chain(&own).copied().collect();
    let balances: Vec<_> = candidates.iter().map(|address| (*address, 0)).collect();
    expect_balances(&sdk, &balances);
    let signer = HostSigner::holding_every_key();
    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));

    let registered = register(&wallet, SINCE, &signer, &resolver);

    assert_eq!(
        registered.result.code,
        PlatformWalletFFIResultCode::ErrorUnknown,
        "{}",
        message(&registered.result)
    );
    assert!(message(&registered.result).contains("Insufficient balance"));
    assert_eq!(
        registered.result.payment_delivery,
        PlatformWalletFFIPaymentDelivery::NotSent
    );
    assert!(signer.asked().is_empty());
    registered.assert_outputs_untouched();
}

/// A panic may have come after the broadcast, and the code says so.
#[test]
fn should_report_a_panic_as_possibly_sent() {
    let wallet = wallet_over(sdk_at(SINCE));
    let signer = HostSigner::default();
    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
    PANIC_ON_NEXT_USE.with(|panic| panic.set(true));

    let registered = register(&wallet, SINCE, &signer, &resolver);

    assert_eq!(
        registered.result.code,
        PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed
    );
    assert_eq!(
        registered.result.payment_delivery,
        PlatformWalletFFIPaymentDelivery::MaybeSent
    );
    assert!(signer.asked().is_empty());
    registered.assert_outputs_untouched();
}
