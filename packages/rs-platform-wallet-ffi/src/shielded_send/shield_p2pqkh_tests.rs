//! Shields that spend the wallet's own `P2pqkh` addresses, and their preflight.

use super::*;
use crate::persistence::FFIPersister;
use crate::test_fixtures::{
    assert_overtaken, message, mock_manager_over, p2pqkh_and_viewing_key_storing_persister,
    p2pqkh_storing_persister, CountingResolver, HostSigner,
};
use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dpp::fee::Credits;
use dpp::version::PlatformVersion;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::PlatformP2PKHAddress;
use platform_wallet::seed_for_mnemonic;
use platform_wallet::test_support::TEST_PLATFORM_WALLET_MNEMONIC;
use platform_wallet::wallet::shielded::OrchardKeySet;
use platform_wallet::PlatformWallet;
use std::sync::Arc;

const DASH: Credits = 100_000_000_000;

/// The first protocol version with `P2pqkh` addresses, and with the archive fee.
const SINCE: u32 = 16;

/// What a shield keeps on its fee-paying input where no archive fee is charged.
const RESERVE_BEFORE: Credits = 228_280_000;

/// The code of a shield refused because the wallet has no shielded keys bound.
const NOT_BOUND: PlatformWalletFFIResultCode = PlatformWalletFFIResultCode::ErrorWalletOperation;

const OTHER_MNEMONIC: &str =
    "legal winner thank year wave sausage worth useful legal winner thank yellow";

/// The Orchard address of another wallet.
fn third_party() -> [u8; 43] {
    OrchardKeySet::from_seed(&[0x24; 32], dashcore::Network::Testnet, 0)
        .expect("keys")
        .default_address
        .to_raw_address_bytes()
}

/// A manager whose wallet of the test mnemonic has a shielded coordinator and no shielded keys
/// bound: a shield that gets past its inputs' signers is refused there, with nothing built.
struct Fixture {
    handle: Handle,
    wallet: Arc<PlatformWallet>,
    wallet_id: [u8; 32],
    store_path: std::path::PathBuf,
}

impl Fixture {
    /// Over a mock SDK that speaks `version` on a network proven to run it.
    fn at(version: u32) -> Self {
        Self::over(version, p2pqkh_storing_persister())
    }

    /// [`Self::at`] with the wallet's shielded keys bound, so a shield gets as far as
    /// choosing its inputs.
    fn bound_at(version: u32) -> Self {
        let fixture = Self::over(version, p2pqkh_and_viewing_key_storing_persister());
        let counting = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
        let resolver = counting.handle();
        let accounts = [0u32];
        let bound = unsafe {
            crate::shielded_sync::platform_wallet_manager_bind_shielded(
                fixture.handle,
                fixture.wallet_id.as_ptr(),
                resolver,
                accounts.as_ptr(),
                accounts.len(),
            )
        };
        unsafe { rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver) };
        assert_eq!(bound.code, PlatformWalletFFIResultCode::Success);
        fixture
    }

    fn over(version: u32, persister: FFIPersister) -> Self {
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(dashcore::Network::Testnet)
            .with_version(PlatformVersion::get(version).expect("a known version"))
            .build()
            .expect("mock sdk");
        sdk.mock_verified_protocol_version(version)
            .expect("a mock SDK takes a verified version");
        let manager = mock_manager_over(sdk, persister);
        let store_path = std::env::temp_dir().join(format!(
            "ffi-shield-p2pqkh-{}-{}.sqlite",
            std::process::id(),
            next_handle()
        ));
        let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").expect("the seed");
        let wallet = runtime().block_on(async {
            let wallet = manager
                .create_wallet_from_seed_bytes(
                    dashcore::Network::Testnet,
                    &seed,
                    WalletAccountCreationOptions::Default,
                    Some(0),
                )
                .await
                .expect("create wallet");
            manager
                .configure_shielded(&store_path)
                .await
                .expect("configure shielded");
            wallet
        });
        Self {
            handle: PLATFORM_WALLET_MANAGER_STORAGE.insert(manager),
            wallet_id: wallet.wallet_id(),
            wallet,
            store_path,
        }
    }

    /// Records `balance` as what Platform proved for the wallet's `P2pqkh` address `index`.
    fn fund_p2pqkh(&self, index: usize, balance: Credits) {
        let address = self.wallet.platform().p2pqkh_addresses()[index].address();
        let mut proved = AddressInfos::new();
        proved.insert(
            address,
            Some(AddressInfo {
                address,
                nonce: 0,
                balance,
            }),
        );
        runtime().block_on(
            self.wallet
                .platform()
                .reconcile_address_infos(&proved, 100, "test"),
        );
    }

    /// Gives the `P2pkh` address `hash` of the first payment account `balance` credits, as a
    /// wallet loaded from its store holds them.
    fn fund_p2pkh(&self, hash: [u8; 20], balance: Credits) {
        runtime().block_on(async {
            self.wallet
                .wallet_manager()
                .write()
                .await
                .get_wallet_info_mut(&self.wallet_id)
                .expect("wallet info")
                .core_wallet
                .platform_payment_managed_account_at_index_mut(
                    ChildIndex::new(0).expect("a normal index"),
                )
                .expect("the first payment account")
                .set_address_credit_balance(PlatformP2PKHAddress::new(hash), balance, None);
        });
    }

    fn preflight(&self, with_p2pqkh: bool) -> ShieldedShieldPreflightFFI {
        let mut out = ShieldedShieldPreflightFFI::default();
        let result = unsafe {
            if with_p2pqkh {
                platform_wallet_manager_shielded_shield_preflight_with_p2pqkh(
                    self.handle,
                    self.wallet_id.as_ptr(),
                    0,
                    &mut out,
                )
            } else {
                platform_wallet_manager_shielded_shield_preflight(
                    self.handle,
                    self.wallet_id.as_ptr(),
                    0,
                    &mut out,
                )
            }
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        out
    }

    /// Both shields that take a resolver, the one into the wallet's own pool first.
    fn shield(
        &self,
        signer: &HostSigner,
        resolver: &CountingResolver,
    ) -> [PlatformWalletFFIResult; 2] {
        let recipient = third_party();
        let signer = signer.handle();
        let resolver = resolver.handle();
        let results = unsafe {
            [
                platform_wallet_manager_shielded_shield_with_mnemonic_resolver(
                    self.handle,
                    self.wallet_id.as_ptr(),
                    0,
                    0,
                    DASH,
                    signer,
                    resolver,
                ),
                platform_wallet_manager_shielded_shield_to_recipient_with_mnemonic_resolver(
                    self.handle,
                    self.wallet_id.as_ptr(),
                    0,
                    0,
                    recipient.as_ptr(),
                    DASH,
                    std::ptr::null(),
                    signer,
                    resolver,
                ),
            ]
        };
        unsafe {
            rs_sdk_ffi::dash_sdk_signer_destroy(signer);
            rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver);
        }
        results
    }

    /// The shield that takes no resolver.
    fn shield_without_resolver(&self, signer: &HostSigner) -> PlatformWalletFFIResult {
        let signer = signer.handle();
        let result = unsafe {
            platform_wallet_manager_shielded_shield(
                self.handle,
                self.wallet_id.as_ptr(),
                0,
                0,
                DASH,
                signer,
            )
        };
        unsafe { rs_sdk_ffi::dash_sdk_signer_destroy(signer) };
        result
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        PLATFORM_WALLET_MANAGER_STORAGE.remove(self.handle);
        let _ = std::fs::remove_file(&self.store_path);
    }
}

#[test]
fn should_count_the_p2pqkh_addresses_only_in_the_preflight_that_names_them() {
    let fixture = Fixture::at(SINCE);
    fixture.fund_p2pqkh(0, 3 * DASH);

    let uncounted = fixture.preflight(false);
    assert!(!uncounted.can_shield);
    assert_eq!(uncounted.account_balance_credits, 0);
    assert_eq!(uncounted.max_shieldable_credits, 0);

    let counted = fixture.preflight(true);
    assert!(counted.can_shield);
    assert_eq!(counted.account_balance_credits, 3 * DASH);
    assert_eq!(counted.usable_balance_credits, 3 * DASH);
    assert_eq!(
        counted.max_shieldable_credits,
        3 * DASH - counted.fee_reserve_credits
    );
    // The reserve holds the bytes of the post-quantum witness, more than 5 kB of them.
    let archive_fee_per_byte = 6_750;
    assert!(counted.fee_reserve_credits > RESERVE_BEFORE + 13_000 * archive_fee_per_byte);

    // A classical address sorts first and pays the fee: both kinds are counted together.
    fixture.fund_p2pkh([1; 20], DASH);
    let both = fixture.preflight(true);
    assert_eq!(both.account_balance_credits, 4 * DASH);
    assert_eq!(
        both.max_shieldable_credits,
        4 * DASH - both.fee_reserve_credits
    );
    let classical_only = fixture.preflight(false);
    assert_eq!(classical_only.account_balance_credits, DASH);
    assert!(classical_only.fee_reserve_credits < both.fee_reserve_credits);
}

#[test]
fn should_read_the_mnemonic_only_when_a_p2pqkh_address_holds_credits() {
    let fixture = Fixture::at(SINCE);
    fixture.fund_p2pkh([1; 20], 2 * DASH);
    let signer = HostSigner::holding_every_key();
    let without_resolver = fixture.shield_without_resolver(&signer);
    assert_eq!(without_resolver.code, NOT_BOUND);

    // Nothing to sign for in Rust: the call is the one that takes no resolver.
    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
    for result in fixture.shield(&signer, &resolver) {
        assert_eq!(result.code, without_resolver.code);
        assert_eq!(result.payment_delivery, without_resolver.payment_delivery);
    }
    assert_eq!(resolver.asked(), 0);

    // An address with nothing proved for it changes nothing; credits on one do.
    fixture.fund_p2pqkh(0, 0);
    fixture.shield(&signer, &resolver);
    assert_eq!(resolver.asked(), 0);
    fixture.fund_p2pqkh(1, DASH);
    for result in fixture.shield(&signer, &resolver) {
        assert_eq!(result.code, without_resolver.code);
    }
    assert_eq!(resolver.asked(), 2);
    assert!(signer.asked().is_empty());
}

#[test]
fn should_refuse_a_missing_mnemonic_and_one_of_another_wallet_with_nothing_sent() {
    let fixture = Fixture::at(SINCE);
    fixture.fund_p2pqkh(0, 3 * DASH);
    for (phrase, delivery) in [
        (None, PlatformWalletFFIPaymentDelivery::Unknown),
        (
            Some(OTHER_MNEMONIC),
            PlatformWalletFFIPaymentDelivery::NotSent,
        ),
    ] {
        let signer = HostSigner::holding_every_key();
        let resolver = CountingResolver::new(phrase);
        for result in fixture.shield(&signer, &resolver) {
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorWalletOperation,
                "{}",
                message(&result)
            );
            assert_eq!(result.payment_delivery, delivery);
        }
        assert_eq!(resolver.asked(), 2);
        assert!(signer.asked().is_empty());
    }
}

#[test]
fn should_shield_as_before_on_a_network_below_protocol_version_16() {
    let fixture = Fixture::at(SINCE - 1);
    fixture.fund_p2pkh([1; 20], 2 * DASH);
    // Credits the wallet holds for an address the network does not have yet.
    fixture.fund_p2pqkh(0, 5 * DASH);

    let before = ShieldedShieldPreflightFFI {
        can_shield: true,
        account_balance_credits: 2 * DASH,
        usable_balance_credits: 2 * DASH,
        fee_reserve_credits: RESERVE_BEFORE,
        max_shieldable_credits: 2 * DASH - RESERVE_BEFORE,
    };
    assert_eq!(fixture.preflight(false), before);
    assert_eq!(fixture.preflight(true), before);

    let signer = HostSigner::holding_every_key();
    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
    for result in fixture.shield(&signer, &resolver) {
        assert_eq!(result.code, NOT_BOUND);
    }
    assert_eq!(resolver.asked(), 0);
}

#[test]
fn should_refuse_null_pointers_before_the_mnemonic_is_read() {
    let fixture = Fixture::at(SINCE);
    fixture.fund_p2pqkh(0, 3 * DASH);
    let host = HostSigner::default();
    let signer = host.handle();
    let counting = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
    let resolver = counting.handle();
    let recipient = [0u8; 43];
    let id = fixture.wallet_id.as_ptr();
    let refused = unsafe {
        [
            platform_wallet_manager_shielded_shield_with_mnemonic_resolver(
                fixture.handle,
                std::ptr::null(),
                0,
                0,
                DASH,
                signer,
                resolver,
            ),
            platform_wallet_manager_shielded_shield_with_mnemonic_resolver(
                fixture.handle,
                id,
                0,
                0,
                DASH,
                std::ptr::null(),
                resolver,
            ),
            platform_wallet_manager_shielded_shield_with_mnemonic_resolver(
                fixture.handle,
                id,
                0,
                0,
                DASH,
                signer,
                std::ptr::null_mut(),
            ),
            platform_wallet_manager_shielded_shield_to_recipient_with_mnemonic_resolver(
                fixture.handle,
                id,
                0,
                0,
                std::ptr::null(),
                DASH,
                std::ptr::null(),
                signer,
                resolver,
            ),
            platform_wallet_manager_shielded_shield_to_recipient_with_mnemonic_resolver(
                fixture.handle,
                id,
                0,
                0,
                recipient.as_ptr(),
                DASH,
                std::ptr::null(),
                signer,
                std::ptr::null_mut(),
            ),
            platform_wallet_manager_shielded_shield_preflight_with_p2pqkh(
                fixture.handle,
                id,
                0,
                std::ptr::null_mut(),
            ),
        ]
    };
    for result in &refused {
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }
    assert_eq!(counting.asked(), 0);
    unsafe {
        rs_sdk_ffi::dash_sdk_signer_destroy(signer);
        rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver);
    }
}

/// A host that asks for the capacity from a callback of the wallet's runtime gets an error
/// from both preflights, not the abort a nested block would be.
#[test]
fn should_refuse_a_preflight_from_a_runtime_thread_and_write_nothing() {
    let fixture = Fixture::at(SINCE);
    fixture.fund_p2pqkh(0, 3 * DASH);
    const UNTOUCHED: ShieldedShieldPreflightFFI = ShieldedShieldPreflightFFI {
        can_shield: true,
        account_balance_credits: 7,
        usable_balance_credits: 7,
        fee_reserve_credits: 7,
        max_shieldable_credits: 7,
    };
    let id = fixture.wallet_id.as_ptr();
    let refused = tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            let mut outs = [UNTOUCHED; 2];
            let results = unsafe {
                [
                    platform_wallet_manager_shielded_shield_preflight(
                        fixture.handle,
                        id,
                        0,
                        &mut outs[0],
                    ),
                    platform_wallet_manager_shielded_shield_preflight_with_p2pqkh(
                        fixture.handle,
                        id,
                        0,
                        &mut outs[1],
                    ),
                ]
            };
            (results, outs)
        });
    for result in &refused.0 {
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
        assert!(message(result).contains("outside any Tokio runtime"));
    }
    assert_eq!(refused.1, [UNTOUCHED; 2]);
}

impl Fixture {
    /// The four shields that take a fee limit: into the wallet's own pool and to a third
    /// party, each without and with a resolver.
    fn shield_within_fee_limit(
        &self,
        max_fee_credits: u64,
        signer: &HostSigner,
        resolver: &CountingResolver,
    ) -> [PlatformWalletFFIResult; 4] {
        let recipient = third_party();
        let id = self.wallet_id.as_ptr();
        let signer = signer.handle();
        let resolver = resolver.handle();
        let results = unsafe {
            [
                platform_wallet_manager_shielded_shield_within_fee_limit(
                    self.handle,
                    id,
                    0,
                    0,
                    DASH,
                    max_fee_credits,
                    signer,
                ),
                platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit(
                    self.handle,
                    id,
                    0,
                    0,
                    recipient.as_ptr(),
                    DASH,
                    std::ptr::null(),
                    max_fee_credits,
                    signer,
                ),
                platform_wallet_manager_shielded_shield_within_fee_limit_with_mnemonic_resolver(
                    self.handle,
                    id,
                    0,
                    0,
                    DASH,
                    max_fee_credits,
                    signer,
                    resolver,
                ),
                platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit_with_mnemonic_resolver(
                    self.handle,
                    id,
                    0,
                    0,
                    recipient.as_ptr(),
                    DASH,
                    std::ptr::null(),
                    max_fee_credits,
                    signer,
                    resolver,
                ),
            ]
        };
        unsafe {
            rs_sdk_ffi::dash_sdk_signer_destroy(signer);
            rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver);
        }
        results
    }
}

#[test]
fn should_report_a_shield_above_its_fee_limit_as_code_116_with_nothing_sent() {
    let refused = map_spend_result(
        Err(PlatformWalletError::AddressFeeAboveLimit {
            fee_credits: 322_530_000,
            max_fee_credits: 228_280_000,
        }),
        "shielded shield",
    );
    assert_eq!(
        refused.code,
        PlatformWalletFFIResultCode::ErrorAddressFeeAboveLimit
    );
    assert_eq!(
        PlatformWalletFFIResultCode::ErrorAddressFeeAboveLimit as i32,
        116
    );
    assert_eq!(
        refused.payment_delivery,
        PlatformWalletFFIPaymentDelivery::NotSent
    );
    let detail: serde_json::Value = serde_json::from_str(&message(&refused)).expect("json");
    assert_eq!(detail["feeCredits"], 322_530_000u64);
    assert_eq!(detail["maxFeeCredits"], 228_280_000u64);
}

#[test]
fn should_take_a_shield_with_a_fee_limit_as_far_as_one_without() {
    let fixture = Fixture::at(SINCE);
    fixture.fund_p2pkh([1; 20], 2 * DASH);
    let signer = HostSigner::holding_every_key();
    let without_limit = fixture.shield_without_resolver(&signer);
    assert_eq!(without_limit.code, NOT_BOUND);

    // No `P2pqkh` address holds credits: no limit makes a shield read the mnemonic.
    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
    for max_fee_credits in [0, u64::MAX] {
        for result in fixture.shield_within_fee_limit(max_fee_credits, &signer, &resolver) {
            assert_eq!(result.code, without_limit.code, "{}", message(&result));
            assert_eq!(result.payment_delivery, without_limit.payment_delivery);
        }
    }
    assert_eq!(resolver.asked(), 0);
    assert!(signer.asked().is_empty());
}

#[test]
fn should_refuse_null_pointers_of_a_shield_with_a_fee_limit() {
    let fixture = Fixture::at(SINCE);
    fixture.fund_p2pqkh(0, 3 * DASH);
    let host = HostSigner::default();
    let signer = host.handle();
    let counting = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
    let resolver = counting.handle();
    let recipient = [0u8; 43];
    let id = fixture.wallet_id.as_ptr();
    let refused = unsafe {
        [
            platform_wallet_manager_shielded_shield_within_fee_limit(
                fixture.handle,
                std::ptr::null(),
                0,
                0,
                DASH,
                DASH,
                signer,
            ),
            platform_wallet_manager_shielded_shield_within_fee_limit(
                fixture.handle,
                id,
                0,
                0,
                DASH,
                DASH,
                std::ptr::null(),
            ),
            platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit(
                fixture.handle,
                id,
                0,
                0,
                std::ptr::null(),
                DASH,
                std::ptr::null(),
                DASH,
                signer,
            ),
            platform_wallet_manager_shielded_shield_within_fee_limit_with_mnemonic_resolver(
                fixture.handle,
                id,
                0,
                0,
                DASH,
                DASH,
                signer,
                std::ptr::null_mut(),
            ),
            platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit_with_mnemonic_resolver(
                fixture.handle,
                id,
                0,
                0,
                recipient.as_ptr(),
                DASH,
                std::ptr::null(),
                DASH,
                signer,
                std::ptr::null_mut(),
            ),
        ]
    };
    for result in &refused {
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }
    assert_eq!(counting.asked(), 0);
    unsafe {
        rs_sdk_ffi::dash_sdk_signer_destroy(signer);
        rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver);
    }
}

#[test]
fn should_refuse_a_shield_above_the_limit_each_export_was_given() {
    let fixture = Fixture::bound_at(SINCE);
    fixture.fund_p2pkh([1; 20], 2 * DASH);
    let reserve = fixture.preflight(true).fee_reserve_credits;
    let signer = HostSigner::holding_every_key();
    let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));

    for result in fixture.shield_within_fee_limit(reserve - 1, &signer, &resolver) {
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorAddressFeeAboveLimit,
            "{}",
            message(&result)
        );
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        let detail: serde_json::Value = serde_json::from_str(&message(&result)).expect("json");
        assert_eq!(detail["feeCredits"], reserve);
        assert_eq!(detail["maxFeeCredits"], reserve - 1);
    }
    // At the limit each export goes on past it, to the nonces this mock SDK does not answer.
    for result in fixture.shield_within_fee_limit(reserve, &signer, &resolver) {
        assert_ne!(
            result.code,
            PlatformWalletFFIResultCode::ErrorAddressFeeAboveLimit,
            "{}",
            message(&result)
        );
        assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
    }
    assert!(signer.asked().is_empty());
}

/// A C function that shields with a resolver: its name, and the call it gets.
type ShieldWithResolver = (
    &'static str,
    unsafe fn(
        &Fixture,
        *const u8,
        *mut SignerHandle,
        *mut MnemonicResolverHandle,
    ) -> PlatformWalletFFIResult,
);

/// Every C function that shields from Platform addresses with a resolver.
const SHIELDS_WITH_RESOLVER: [ShieldWithResolver; 8] = [
    ("shield", |fixture, _, signer, resolver| unsafe {
        platform_wallet_manager_shielded_shield_with_mnemonic_resolver(
            fixture.handle,
            fixture.wallet_id.as_ptr(),
            0,
            0,
            DASH,
            signer,
            resolver,
        )
    }),
    ("shield, evidence", |fixture, _, signer, resolver| unsafe {
        platform_wallet_manager_shielded_shield_with_mnemonic_resolver_with_wait_result(
            fixture.handle,
            fixture.wallet_id.as_ptr(),
            0,
            0,
            DASH,
            signer,
            resolver,
            std::ptr::null_mut(),
        )
    }),
    ("shield, limit", |fixture, _, signer, resolver| unsafe {
        platform_wallet_manager_shielded_shield_within_fee_limit_with_mnemonic_resolver(
            fixture.handle,
            fixture.wallet_id.as_ptr(),
            0,
            0,
            DASH,
            u64::MAX,
            signer,
            resolver,
        )
    }),
    (
        "shield, limit, evidence",
        |fixture, _, signer, resolver| unsafe {
            platform_wallet_manager_shielded_shield_within_fee_limit_with_mnemonic_resolver_with_wait_result(
            fixture.handle,
            fixture.wallet_id.as_ptr(),
            0,
            0,
            DASH,
            u64::MAX,
            signer,
            resolver,
            std::ptr::null_mut(),
        )
        },
    ),
    (
        "to recipient",
        |fixture, recipient, signer, resolver| unsafe {
            platform_wallet_manager_shielded_shield_to_recipient_with_mnemonic_resolver(
                fixture.handle,
                fixture.wallet_id.as_ptr(),
                0,
                0,
                recipient,
                DASH,
                std::ptr::null(),
                signer,
                resolver,
            )
        },
    ),
    (
        "to recipient, evidence",
        |fixture, recipient, signer, resolver| unsafe {
            platform_wallet_manager_shielded_shield_to_recipient_with_mnemonic_resolver_with_wait_result(
            fixture.handle,
            fixture.wallet_id.as_ptr(),
            0,
            0,
            recipient,
            DASH,
            std::ptr::null(),
            signer,
            resolver,
            std::ptr::null_mut(),
        )
        },
    ),
    (
        "to recipient, limit",
        |fixture, recipient, signer, resolver| unsafe {
            platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit_with_mnemonic_resolver(
            fixture.handle,
            fixture.wallet_id.as_ptr(),
            0,
            0,
            recipient,
            DASH,
            std::ptr::null(),
            u64::MAX,
            signer,
            resolver,
        )
        },
    ),
    (
        "to recipient, limit, evidence",
        |fixture, recipient, signer, resolver| unsafe {
            platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit_with_mnemonic_resolver_with_wait_result(
            fixture.handle,
            fixture.wallet_id.as_ptr(),
            0,
            0,
            recipient,
            DASH,
            std::ptr::null(),
            u64::MAX,
            signer,
            resolver,
            std::ptr::null_mut(),
        )
        },
    ),
];

/// Another shield of the account is recorded, executes and is closed while the host looks up the
/// recovery phrase: this one was asked for before, so it is told and not paid as well.
#[test]
fn should_refuse_a_shield_overtaken_while_the_mnemonic_was_read() {
    let fixture = Fixture::bound_at(SINCE);
    fixture.fund_p2pqkh(0, 3 * DASH);
    let recipient = third_party();
    let mut not_told = Vec::new();
    for (export, shield) in SHIELDS_WITH_RESOLVER {
        let other = Arc::clone(&fixture.wallet);
        let resolver =
            CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC)).meanwhile(move || {
                let begun = other
                    .begin_shield_from_account(0, 0, None, DASH, [0; 36], None)
                    .expect("begun");
                runtime().block_on(begun.execute_for_test());
            });
        let host = HostSigner::default();
        let (signer, handle) = (host.handle(), resolver.handle());

        let refused = unsafe { shield(&fixture, recipient.as_ptr(), signer, handle) };

        if refused.code == PlatformWalletFFIResultCode::ErrorEarlierOperationExecuted {
            assert_overtaken(&refused, &host, &resolver);
        } else {
            not_told.push((export, refused.code, message(&refused)));
        }
        unsafe {
            rs_sdk_ffi::dash_sdk_signer_destroy(signer);
            rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(handle);
        }
    }
    assert!(not_told.is_empty(), "{not_told:#?}");
}
