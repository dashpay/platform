use super::*;
use crate::{
    broadcast_outcome::test_sdks::cold_sdk_refusing_connections,
    changeset::SHIELDED_RECIPIENT_SIZE,
    test_support::{
        cold_mock_sdk_on_network_at, fund_test_platform_wallet, pinned_mock_sdk_on_network_at,
        platform_address_wallet_in, prelude::*, test_platform_wallet_manager,
        test_platform_wallet_manager_with, NoopTestPersister, P2pqkhStoringTestPersister,
    },
    wallet::{
        asset_lock::tracked::{AssetLockStatus, TrackedAssetLock},
        platform_addresses::DEFAULT_P2PQKH_KEY_TYPE,
    },
    PaymentDelivery,
};
use dash_sdk::{query_types::AddressInfo, SdkBuilder};
use dpp::{
    consensus::{basic::BasicError, ConsensusError},
    identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof,
    prelude::AssetLockProof,
    version::LATEST_PLATFORM_VERSION,
};
use key_wallet::{
    account::account_collection::PlatformPaymentAccountKey,
    wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingAccount,
};
use std::sync::Mutex;

#[derive(Debug)]
struct NullAddressSigner;

#[async_trait::async_trait]
impl Signer<PlatformAddress> for NullAddressSigner {
    async fn sign(
        &self,
        _key: &PlatformAddress,
        _data: &[u8],
    ) -> Result<BinaryData, dpp::ProtocolError> {
        unreachable!("underfunded fresh asset lock must fail before address signing")
    }

    async fn sign_create_witness(
        &self,
        _key: &PlatformAddress,
        _data: &[u8],
    ) -> Result<dpp::address_funds::AddressWitness, dpp::ProtocolError> {
        unreachable!("underfunded fresh asset lock must fail before address signing")
    }

    fn can_sign_with(&self, _key: &PlatformAddress) -> bool {
        false
    }
}

struct NullAssetLockSigner;

#[async_trait::async_trait]
impl key_wallet::signer::Signer for NullAssetLockSigner {
    type Error = String;

    fn supported_methods(&self) -> &[key_wallet::signer::SignerMethod] {
        &[]
    }

    async fn sign_ecdsa(
        &self,
        _path: &key_wallet::DerivationPath,
        _sighash: [u8; 32],
    ) -> Result<
        (
            dashcore::crypto::ecdsa::EcdsaSignature,
            dashcore::crypto::ecdsa::EcdsaPublicKey,
        ),
        Self::Error,
    > {
        unreachable!("underfunded fresh asset lock must fail before asset-lock signing")
    }

    async fn public_key(
        &self,
        _path: &key_wallet::DerivationPath,
    ) -> Result<dashcore::crypto::ecdsa::EcdsaPublicKey, Self::Error> {
        unreachable!("underfunded fresh asset lock must fail before asset-lock signing")
    }
}

#[async_trait::async_trait]
impl key_wallet::signer::ExtendedPubKeySigner for NullAssetLockSigner {
    async fn extended_public_key(
        &self,
        _path: &key_wallet::DerivationPath,
    ) -> Result<key_wallet::bip32::ExtendedPubKey, Self::Error> {
        unreachable!("underfunded fresh asset lock must fail before xpub export")
    }
}

fn p2pkh(b: u8) -> PlatformAddress {
    PlatformAddress::P2pkh([b; 20])
}

fn info(addr: PlatformAddress) -> AddressInfo {
    AddressInfo {
        address: addr,
        balance: 1_000,
        nonce: 0,
    }
}

fn owned(tags: &[u8]) -> impl Fn(&PlatformAddress) -> bool + '_ {
    move |addr: &PlatformAddress| {
        tags.iter()
            .any(|t| p2pkh(*t) == *addr || p2pqkh(*t) == *addr)
    }
}

fn p2pqkh(b: u8) -> PlatformAddress {
    PlatformAddress::P2pqkh([b; 32])
}

fn check(
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
    ownership: RecipientOwnership,
    owned_tags: &[u8],
) -> WalletResult<()> {
    validate_recipient_map(addresses, ownership, 0, owned(owned_tags))
}

#[test]
fn all_owned_rejects_external_explicit_recipient() {
    let mut addresses = BTreeMap::new();
    addresses.insert(p2pkh(0xBB), Some(500)); // Bob — not ours
    addresses.insert(p2pkh(0xAA), None); // our change
    let err = check(&addresses, RecipientOwnership::AllOwned, &[0xAA]).unwrap_err();
    let msg = format!("{err}");
    assert!(
        msg.contains("does not belong to platform account index"),
        "unexpected error: {msg}"
    );
}

#[test]
fn all_owned_accepts_fully_owned_recipient_set() {
    let mut addresses = BTreeMap::new();
    addresses.insert(p2pkh(0xAA), Some(500));
    addresses.insert(p2pkh(0xAB), None);
    check(&addresses, RecipientOwnership::AllOwned, &[0xAA, 0xAB]).unwrap();
}

#[test]
fn external_accepts_external_explicit_with_owned_remainder() {
    let mut addresses = BTreeMap::new();
    addresses.insert(p2pkh(0xBB), Some(500)); // Bob — external
    addresses.insert(p2pkh(0xAA), None); // Alice's change
    check(
        &addresses,
        RecipientOwnership::ExternalExplicitOutputs,
        &[0xAA],
    )
    .unwrap();
}

#[test]
fn external_accepts_several_external_explicit_recipients() {
    let mut addresses = BTreeMap::new();
    addresses.insert(p2pkh(0xBB), Some(500));
    addresses.insert(p2pkh(0xCC), Some(700));
    addresses.insert(p2pkh(0xAA), None);
    check(
        &addresses,
        RecipientOwnership::ExternalExplicitOutputs,
        &[0xAA],
    )
    .unwrap();
}

#[test]
fn external_rejects_external_remainder() {
    let mut addresses = BTreeMap::new();
    addresses.insert(p2pkh(0xAA), Some(500)); // ours, explicit
    addresses.insert(p2pkh(0xBB), None); // Bob would get the change
    let err = check(
        &addresses,
        RecipientOwnership::ExternalExplicitOutputs,
        &[0xAA],
    )
    .unwrap_err();
    let msg = format!("{err}");
    assert_matches!(
        err,
        PlatformWalletError::AddressNotFound(_),
        "expected AddressNotFound, got: {msg}"
    );
    assert!(
        msg.contains("Remainder (change) address"),
        "the error must name the remainder output: {msg}"
    );
}

#[test]
fn external_rejects_when_nothing_is_owned() {
    let mut addresses = BTreeMap::new();
    addresses.insert(p2pkh(0xBB), Some(500));
    addresses.insert(p2pkh(0xCC), None);
    check(&addresses, RecipientOwnership::ExternalExplicitOutputs, &[]).unwrap_err();
}

#[test]
fn rejects_p2sh_recipient_in_both_modes() {
    let mut addresses = BTreeMap::new();
    addresses.insert(PlatformAddress::P2sh([0xBB; 20]), Some(500));
    addresses.insert(p2pkh(0xAA), None);
    for ownership in [
        RecipientOwnership::AllOwned,
        RecipientOwnership::ExternalExplicitOutputs,
    ] {
        let err = check(&addresses, ownership, &[0xAA]).unwrap_err();
        assert!(
            format!("{err}").contains("Only P2PKH and P2PQKH addresses are supported"),
            "{ownership:?}: unexpected error: {err}"
        );
    }
}

#[test]
fn rejects_p2pqsh_recipient_in_both_modes() {
    let mut addresses = BTreeMap::new();
    addresses.insert(PlatformAddress::P2pqsh([0xBB; 32]), Some(500));
    addresses.insert(p2pqkh(0xAA), None);
    for ownership in [
        RecipientOwnership::AllOwned,
        RecipientOwnership::ExternalExplicitOutputs,
    ] {
        let err = check(&addresses, ownership, &[0xAA, 0xBB]).unwrap_err();
        assert!(
            format!("{err}").contains("Only P2PKH and P2PQKH addresses are supported"),
            "{ownership:?}: unexpected error: {err}"
        );
    }
}

#[test]
fn holds_a_p2pqkh_recipient_to_the_ownership_rules() {
    let mut own = BTreeMap::new();
    own.insert(p2pqkh(0xAA), None);
    for ownership in [
        RecipientOwnership::AllOwned,
        RecipientOwnership::ExternalExplicitOutputs,
    ] {
        check(&own, ownership, &[0xAA]).unwrap();
        let err = check(&own, ownership, &[]).unwrap_err();
        assert!(
            format!("{err}").contains("Remainder (change) address P2PQKH("),
            "{ownership:?}: unexpected error: {err}"
        );
    }

    for remainder in [p2pqkh(0xAA), p2pkh(0xAA)] {
        let mut addresses = BTreeMap::new();
        addresses.insert(p2pqkh(0xBB), Some(500));
        addresses.insert(remainder, None);
        check(
            &addresses,
            RecipientOwnership::ExternalExplicitOutputs,
            &[0xAA],
        )
        .unwrap();
        let err = check(&addresses, RecipientOwnership::AllOwned, &[0xAA]).unwrap_err();
        assert!(
            format!("{err}").contains("does not belong to platform account index"),
            "unexpected error: {err}"
        );
    }
}

#[test]
fn funds_single_key_address_types_only() {
    let funded: Vec<_> = PlatformAddress::one_of_each_type()
        .into_iter()
        .filter(funds_address_type)
        .map(|address| address.type_name())
        .collect();
    assert_eq!(funded, ["P2PKH", "P2PQKH"]);
}

#[test]
fn rejects_zero_remainders() {
    let mut addresses = BTreeMap::new();
    addresses.insert(p2pkh(0xAA), Some(500));
    addresses.insert(p2pkh(0xBB), Some(700));
    for ownership in [
        RecipientOwnership::AllOwned,
        RecipientOwnership::ExternalExplicitOutputs,
    ] {
        let err = check(&addresses, ownership, &[0xAA, 0xBB]).unwrap_err();
        assert!(
            format!("{err}").contains("found 0"),
            "unexpected error: {err}"
        );
    }
}

#[test]
fn rejects_two_remainders() {
    let mut addresses = BTreeMap::new();
    addresses.insert(p2pkh(0xAA), None);
    addresses.insert(p2pkh(0xBB), None);
    for ownership in [
        RecipientOwnership::AllOwned,
        RecipientOwnership::ExternalExplicitOutputs,
    ] {
        let err = check(&addresses, ownership, &[0xAA, 0xBB]).unwrap_err();
        assert!(
            format!("{err}").contains("found 2"),
            "unexpected error: {err}"
        );
    }
}

#[test]
fn rejects_empty_recipient_map() {
    let addresses = BTreeMap::new();
    for ownership in [
        RecipientOwnership::AllOwned,
        RecipientOwnership::ExternalExplicitOutputs,
    ] {
        let err = check(&addresses, ownership, &[]).unwrap_err();
        assert!(
            format!("{err}").contains("at least one recipient address"),
            "unexpected error: {err}"
        );
    }
}

#[test]
fn remainder_fee_strategy_targets_the_remainder_output() {
    let alice = p2pkh(0x0A);
    let bob = p2pkh(0xBB);
    let carol = p2pkh(0xCC);

    let mut addresses = BTreeMap::new();
    addresses.insert(bob, Some(500));
    addresses.insert(carol, Some(700));
    addresses.insert(alice, None);

    let keys: Vec<PlatformAddress> = addresses.keys().copied().collect();
    assert_eq!(keys, vec![alice, bob, carol]);

    let strategy = remainder_fee_strategy(&addresses).unwrap();
    assert_eq!(strategy, vec![AddressFundsFeeStrategyStep::ReduceOutput(0)]);

    let mut addresses = BTreeMap::new();
    addresses.insert(carol, None);
    addresses.insert(alice, Some(500));
    addresses.insert(bob, Some(700));

    let strategy = remainder_fee_strategy(&addresses).unwrap();
    assert_eq!(strategy, vec![AddressFundsFeeStrategyStep::ReduceOutput(2)]);

    let keys: Vec<PlatformAddress> = addresses.keys().copied().collect();
    let AddressFundsFeeStrategyStep::ReduceOutput(index) = strategy[0] else {
        panic!("expected a ReduceOutput step");
    };
    assert_eq!(keys[index as usize], carol);
    assert_eq!(addresses[&keys[index as usize]], None);
}

#[test]
fn remainder_fee_strategy_handles_a_middle_remainder() {
    let mut addresses = BTreeMap::new();
    addresses.insert(p2pkh(0xCC), Some(700));
    addresses.insert(p2pkh(0x0A), Some(500));
    addresses.insert(p2pkh(0xBB), None);
    addresses.insert(p2pkh(0xDD), Some(900));

    let strategy = remainder_fee_strategy(&addresses).unwrap();
    assert_eq!(strategy, vec![AddressFundsFeeStrategyStep::ReduceOutput(1)]);

    let keys: Vec<PlatformAddress> = addresses.keys().copied().collect();
    assert_eq!(addresses[&keys[1]], None);
}

#[test]
fn remainder_fee_strategy_orders_p2pkh_before_p2sh() {
    let mut addresses = BTreeMap::new();
    addresses.insert(PlatformAddress::P2sh([0x01; 20]), Some(500));
    addresses.insert(p2pkh(0xFF), None);

    let keys: Vec<PlatformAddress> = addresses.keys().copied().collect();
    assert_eq!(keys, vec![p2pkh(0xFF), PlatformAddress::P2sh([0x01; 20])]);

    let strategy = remainder_fee_strategy(&addresses).unwrap();
    assert_eq!(strategy, vec![AddressFundsFeeStrategyStep::ReduceOutput(0)]);
}

#[test]
fn remainder_fee_strategy_rejects_a_map_with_no_remainder() {
    let mut addresses = BTreeMap::new();
    addresses.insert(p2pkh(0x0A), Some(500));
    addresses.insert(p2pkh(0xBB), Some(700));

    let err = remainder_fee_strategy(&addresses).unwrap_err();
    assert!(
        format!("{err}").contains("exactly one remainder"),
        "unexpected error: {err}"
    );
}

#[test]
fn address_funding_floor_rounds_credits_up_to_duffs() {
    assert_eq!(ceil_credits_to_duffs(0), 0);
    assert_eq!(ceil_credits_to_duffs(CREDITS_PER_DUFF), 1);
    assert_eq!(ceil_credits_to_duffs(CREDITS_PER_DUFF + 1), 2);
}

#[test]
fn should_preserve_the_static_address_funding_floor_before_archive_fees() {
    assert_eq!(
        minimum_address_funding_asset_lock_duffs(1, PlatformVersion::get(15).unwrap()).unwrap(),
        56_000
    );
    assert_eq!(
        minimum_address_funding_asset_lock_duffs(2, PlatformVersion::get(15).unwrap()).unwrap(),
        62_000
    );
}

fn funding_outputs() -> BTreeMap<PlatformAddress, Option<Credits>> {
    BTreeMap::from([
        (PlatformAddress::P2pqkh([1; 32]), Some(1_000_001)),
        (PlatformAddress::P2pqkh([2; 32]), None),
    ])
}

fn fresh_funding_minimum() -> u64 {
    let outputs = funding_outputs();
    let reserve = address_funding_fee_reserve(0, outputs.len(), PlatformVersion::latest()).unwrap();
    (reserve + outputs.values().flatten().sum::<Credits>()).div_ceil(CREDITS_PER_DUFF)
}

#[test]
fn fresh_asset_lock_floor_rejects_undersized_exact_amount() {
    let required = fresh_funding_minimum();
    let funding = AssetLockFunding::FromWalletBalance {
        amount_duffs: required - 1,
        account_index: 0,
        max_fee_duffs: None,
    };

    let err = enforce_asset_lock_amount_covers_address_funding_floor(
        funding,
        &funding_outputs(),
        LATEST_PLATFORM_VERSION,
    )
    .unwrap_err();

    match err {
        PlatformWalletError::AssetLockInsufficientFunds {
            available,
            required: actual_required,
        } => {
            assert_eq!(available, required - 1);
            assert_eq!(actual_required, required);
        }
        other => panic!("expected AssetLockInsufficientFunds, got {other:?}"),
    }
}

#[test]
fn fresh_asset_lock_floor_accepts_exact_minimum() {
    let required = fresh_funding_minimum();
    let funding = AssetLockFunding::FromWalletBalance {
        amount_duffs: required,
        account_index: 0,
        max_fee_duffs: None,
    };

    let funding = enforce_asset_lock_amount_covers_address_funding_floor(
        funding,
        &funding_outputs(),
        LATEST_PLATFORM_VERSION,
    )
    .unwrap();

    assert_matches!(
        funding,
        AssetLockFunding::FromWalletBalance {
            amount_duffs,
            account_index: 0,
            max_fee_duffs: None,
        } if amount_duffs == required);
}

#[test]
fn address_funding_floor_is_installed_for_fresh_drain_builds() {
    let required = fresh_funding_minimum();
    let funding = AssetLockFunding::DrainAccountBalance {
        account: AssetLockFundingAccount::Bip44 {
            account_index: ChildIndex::ZERO,
        },
        minimum_lock_duffs: None,
    };

    let funding = enforce_asset_lock_amount_covers_address_funding_floor(
        funding,
        &funding_outputs(),
        LATEST_PLATFORM_VERSION,
    )
    .unwrap();

    match funding {
        AssetLockFunding::DrainAccountBalance {
            minimum_lock_duffs, ..
        } => assert_eq!(minimum_lock_duffs, Some(required)),
        other => panic!("expected DrainAccountBalance, got {other:?}"),
    }
}

#[test]
fn address_funding_floor_preserves_higher_fresh_drain_floor() {
    let required = fresh_funding_minimum();
    let higher_floor = required + 1;
    let funding = AssetLockFunding::DrainAccountBalance {
        account: AssetLockFundingAccount::Bip44 {
            account_index: ChildIndex::ZERO,
        },
        minimum_lock_duffs: Some(higher_floor),
    };

    let funding = enforce_asset_lock_amount_covers_address_funding_floor(
        funding,
        &funding_outputs(),
        LATEST_PLATFORM_VERSION,
    )
    .unwrap();

    match funding {
        AssetLockFunding::DrainAccountBalance {
            minimum_lock_duffs, ..
        } => assert_eq!(minimum_lock_duffs, Some(higher_floor)),
        other => panic!("expected DrainAccountBalance, got {other:?}"),
    }
}

#[test]
fn address_funding_floor_does_not_block_existing_asset_lock_resume() {
    let funding = AssetLockFunding::FromExistingAssetLock {
        out_point: dashcore::OutPoint::null(),
        consume_invitation_voucher: false,
    };

    let funding = enforce_asset_lock_amount_covers_address_funding_floor(
        funding,
        &funding_outputs(),
        LATEST_PLATFORM_VERSION,
    )
    .unwrap();

    assert_matches!(
        funding,
        AssetLockFunding::FromExistingAssetLock {
            out_point,
            consume_invitation_voucher: false
        } if out_point == dashcore::OutPoint::null());
}

#[tokio::test]
async fn fund_from_asset_lock_rejects_underfloor_fresh_lock_before_broadcast() {
    let (manager, wallet_id) = crate::test_support::test_platform_wallet_manager().await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    wallet.sdk().mock_verified_protocol_version(15).unwrap();
    let address = wallet
        .platform()
        .next_unused_receive_address(
            key_wallet::account::account_collection::PlatformPaymentAccountKey {
                account: ChildIndex::ZERO,
                key_class: ChildIndex::ZERO,
            },
        )
        .await
        .unwrap();
    let required = minimum_address_funding_asset_lock_duffs(1, wallet.sdk().version()).unwrap();
    let mut addresses = BTreeMap::new();
    addresses.insert(address, None);

    let err = wallet
        .platform()
        .fund_from_asset_lock(
            AssetLockFunding::FromWalletBalance {
                amount_duffs: required - 1,
                account_index: 0,
                max_fee_duffs: None,
            },
            0,
            addresses,
            vec![],
            &NullAddressSigner,
            &NullAssetLockSigner,
            None,
            None,
        )
        .await
        .unwrap_err();

    match err {
        PlatformWalletError::AssetLockInsufficientFunds {
            available,
            required: actual_required,
        } => {
            assert_eq!(available, required - 1);
            assert_eq!(actual_required, required);
        }
        other => panic!("expected AssetLockInsufficientFunds, got {other:?}"),
    }
}

#[tokio::test]
async fn should_report_the_built_lock_to_the_caller_of_fund_from_asset_lock() {
    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    wallet.sdk().mock_verified_protocol_version(15).unwrap();
    let signer = fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 10_000_000).await;
    let address = wallet
        .platform()
        .next_unused_receive_address(PlatformPaymentAccountKey {
            account: ChildIndex::ZERO,
            key_class: ChildIndex::ZERO,
        })
        .await
        .unwrap();
    let mut addresses = BTreeMap::new();
    addresses.insert(address, None);
    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

    let error = wallet
        .platform()
        .fund_from_asset_lock(
            AssetLockFunding::FromWalletBalance {
                amount_duffs: minimum_address_funding_asset_lock_duffs(1, LATEST_PLATFORM_VERSION)
                    .unwrap(),
                account_index: 0,
                max_fee_duffs: None,
            },
            0,
            addresses,
            vec![],
            &NullAddressSigner,
            &signer,
            None,
            Some(&observer),
        )
        .await
        .unwrap_err();

    let seen = seen.into_inner().unwrap();
    assert_eq!(seen.len(), 1, "{error:?}");
    let wm = wallet.wallet_manager().read().await;
    let info = wm.info(&wallet_id);
    assert!(!info.tracked_asset_locks.contains_key(&seen[0]));
}

#[tokio::test]
async fn should_report_the_built_lock_to_the_caller_of_fund_from_asset_lock_external() {
    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    wallet.sdk().mock_verified_protocol_version(15).unwrap();
    let signer = fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 10_000_000).await;
    let address = wallet
        .platform()
        .next_unused_receive_address(PlatformPaymentAccountKey {
            account: ChildIndex::ZERO,
            key_class: ChildIndex::ZERO,
        })
        .await
        .unwrap();
    let mut addresses = BTreeMap::new();
    addresses.insert(address, None);
    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

    let error = wallet
        .platform()
        .fund_from_asset_lock_external(
            AssetLockFunding::FromWalletBalance {
                amount_duffs: minimum_address_funding_asset_lock_duffs(1, LATEST_PLATFORM_VERSION)
                    .unwrap(),
                account_index: 0,
                max_fee_duffs: None,
            },
            0,
            addresses,
            &NullAddressSigner,
            &signer,
            None,
            Some(&observer),
        )
        .await
        .unwrap_err();

    let seen = seen.into_inner().unwrap();
    assert_eq!(seen.len(), 1, "{error:?}");
    let wm = wallet.wallet_manager().read().await;
    let info = wm.info(&wallet_id);
    assert!(!info.tracked_asset_locks.contains_key(&seen[0]));
}

async fn fund_own_p2pkh_address_on(
    sdk: dash_sdk::Sdk,
) -> (PlatformWalletError, PlatformAddress, Vec<OutPoint>, bool) {
    fund_own_address_on(sdk, false).await
}

async fn fund_own_p2pqkh_address_on(
    sdk: dash_sdk::Sdk,
) -> (PlatformWalletError, PlatformAddress, Vec<OutPoint>, bool) {
    fund_own_address_on(sdk, true).await
}

async fn fund_own_address_on(
    sdk: dash_sdk::Sdk,
    post_quantum: bool,
) -> (PlatformWalletError, PlatformAddress, Vec<OutPoint>, bool) {
    let (manager, wallet_id) =
        test_platform_wallet_manager_with(Arc::new(P2pqkhStoringTestPersister)).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let signer = fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 10_000_000).await;
    let address = if post_quantum {
        wallet
            .platform()
            .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
            .await
            .expect("an address derived at registration")
    } else {
        wallet
            .platform()
            .next_unused_receive_address(PlatformPaymentAccountKey {
                account: ChildIndex::ZERO,
                key_class: ChildIndex::ZERO,
            })
            .await
            .unwrap()
    };
    assert_eq!(address.is_p2pqkh(), post_quantum);
    assert_eq!(address.is_p2pkh(), !post_quantum);
    let amount_duffs = minimum_address_funding_asset_lock_duffs(1, PlatformVersion::latest())
        .unwrap()
        .max(minimum_address_funding_asset_lock_duffs(1, sdk.version()).unwrap());
    let platform = platform_address_wallet_in(
        Arc::new(sdk),
        Arc::clone(wallet.wallet_manager()),
        wallet_id,
    );
    let held = wallet.platform().p2pqkh_book().clone();
    platform.hold_p2pqkh_addresses(&held);
    let mut addresses = BTreeMap::new();
    addresses.insert(address, None);
    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

    let error = platform
        .fund_from_asset_lock(
            AssetLockFunding::FromWalletBalance {
                amount_duffs,
                account_index: 0,
                max_fee_duffs: None,
            },
            0,
            addresses,
            vec![],
            &NullAddressSigner,
            &signer,
            None,
            Some(&observer),
        )
        .await
        .expect_err("the call cannot complete without Core or Platform");

    let tracked = {
        let wm = wallet.wallet_manager().read().await;
        !wm.info(&wallet_id).tracked_asset_locks.is_empty()
    };
    (error, address, seen.into_inner().unwrap(), tracked)
}

#[tokio::test]
async fn should_refuse_a_p2pkh_recipient_before_building_an_asset_lock() {
    let sdk = SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    let (error, address, seen, tracked) = fund_own_p2pkh_address_on(sdk).await;

    assert_refused_as_deprecated_before_any_lock(&error, &address, &seen, tracked);
}

#[tokio::test]
async fn should_refuse_a_p2pkh_recipient_before_building_an_asset_lock_on_a_network_proven_at_protocol_version_16(
) {
    let (error, address, seen, tracked) =
        fund_own_p2pkh_address_on(cold_mock_sdk_on_network_at(16)).await;

    assert_refused_as_deprecated_before_any_lock(&error, &address, &seen, tracked);
}

#[tokio::test]
async fn should_build_the_asset_lock_for_a_p2pkh_recipient_on_a_network_proven_at_protocol_version_15(
) {
    let (error, _address, seen, tracked) =
        fund_own_p2pkh_address_on(cold_mock_sdk_on_network_at(15)).await;

    assert_eq!(seen.len(), 1, "one lock is built: {error:?}");
    assert!(!tracked);
    assert!(
        !matches!(
            error.dispatched_source(),
            PlatformWalletError::Sdk(source) if source.consensus_error().is_some()
        ),
        "the request is not refused by a consensus rule: {error:?}"
    );
}

#[tokio::test]
async fn should_build_the_asset_lock_for_an_own_p2pqkh_recipient_at_the_latest_version() {
    let (error, _address, seen, tracked) =
        fund_own_p2pqkh_address_on(pinned_mock_sdk_on_network_at(16)).await;

    assert_built_and_not_refused_by_a_rule(&error, &seen, tracked);
}

#[tokio::test]
async fn should_refuse_a_p2pqkh_recipient_from_a_pinned_sdk_on_a_network_proven_at_protocol_version_15(
) {
    let (error, _address, seen, tracked) =
        fund_own_p2pqkh_address_on(pinned_mock_sdk_on_network_at(15)).await;

    assert!(seen.is_empty(), "no lock may be built: {seen:?}");
    assert!(!tracked);
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}

#[tokio::test]
async fn should_build_the_asset_lock_for_an_own_p2pqkh_recipient_on_a_network_proven_at_protocol_version_16(
) {
    let (error, _address, seen, tracked) =
        fund_own_p2pqkh_address_on(cold_mock_sdk_on_network_at(16)).await;

    assert_built_and_not_refused_by_a_rule(&error, &seen, tracked);
}

#[tokio::test]
async fn should_refuse_a_p2pqkh_recipient_before_building_an_asset_lock_on_a_network_proven_at_protocol_version_15(
) {
    let (error, _address, seen, tracked) =
        fund_own_p2pqkh_address_on(cold_mock_sdk_on_network_at(15)).await;

    assert!(seen.is_empty(), "no lock may be built: {seen:?}");
    assert!(!tracked);
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    let PlatformWalletError::Sdk(source) = error.dispatched_source() else {
        panic!("expected the SDK's consensus refusal, got {error:?}");
    };
    assert_matches!(
        source.consensus_error(),
        Some(ConsensusError::BasicError(
            BasicError::StateTransitionNotActiveError(_)
        ))
    );
}

#[tokio::test]
async fn should_refuse_a_p2pqkh_remainder_on_a_backend_that_does_not_store_such_addresses() {
    let derived = {
        let (manager, wallet_id) =
            test_platform_wallet_manager_with(Arc::new(P2pqkhStoringTestPersister)).await;
        manager
            .registered_wallet(&wallet_id)
            .await
            .platform()
            .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
            .await
            .unwrap()
    };

    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    assert!(wallet.platform().p2pqkh_addresses().is_empty());
    let signer = fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 10_000_000).await;
    let platform = platform_address_wallet_in(
        Arc::new(pinned_mock_sdk_on_network_at(16)),
        Arc::clone(wallet.wallet_manager()),
        wallet_id,
    );
    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

    let error = platform
        .fund_from_asset_lock(
            AssetLockFunding::FromWalletBalance {
                amount_duffs: minimum_address_funding_asset_lock_duffs(
                    1,
                    PlatformVersion::latest(),
                )
                .unwrap(),
                account_index: 0,
                max_fee_duffs: None,
            },
            0,
            BTreeMap::from([(derived, None)]),
            vec![],
            &NullAddressSigner,
            &signer,
            None,
            Some(&observer),
        )
        .await
        .unwrap_err();

    assert_matches!(&error, PlatformWalletError::AddressNotFound(message)
            if message.contains("Remainder (change) address P2PQKH("));
    assert!(seen.into_inner().unwrap().is_empty());
    let wm = wallet.wallet_manager().read().await;
    assert!(wm.info(&wallet_id).tracked_asset_locks.is_empty());
}

fn assert_built_and_not_refused_by_a_rule(
    error: &PlatformWalletError,
    seen: &[OutPoint],
    tracked: bool,
) {
    assert_eq!(seen.len(), 1, "one lock is built: {error:?}");
    assert!(!tracked);
    assert!(
        !matches!(
            error.dispatched_source(),
            PlatformWalletError::Sdk(source) if source.consensus_error().is_some()
        ),
        "the request is not refused by a consensus rule: {error:?}"
    );
}

#[tokio::test]
async fn should_refuse_a_p2pkh_recipient_before_building_an_asset_lock_when_the_network_version_cannot_be_verified(
) {
    let (sdk, _port) = cold_sdk_refusing_connections();
    let (error, _address, seen, tracked) = fund_own_p2pkh_address_on(sdk).await;

    assert!(seen.is_empty(), "no lock may be built: {seen:?}");
    assert!(!tracked);
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::Sdk(
            dash_sdk::Error::DapiClientError(_) | dash_sdk::Error::NoAvailableAddressesToRetry(_)
        )
    );
}

fn assert_refused_as_deprecated_before_any_lock(
    error: &PlatformWalletError,
    address: &PlatformAddress,
    seen: &[OutPoint],
    tracked: bool,
) {
    assert!(seen.is_empty(), "no lock may be built: {seen:?}");
    assert!(!tracked);
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    let PlatformWalletError::Sdk(source) = error.dispatched_source() else {
        panic!("expected the SDK's consensus refusal, got {error:?}");
    };
    assert_matches!(
            source.consensus_error(),
            Some(ConsensusError::BasicError(
                BasicError::DeprecatedPlatformAddressTypeError(refused)
            )) if refused.address() == address);
}

/// A wallet tracking one asset lock, with its platform-address wallet on an SDK of the
/// caller's choice and one owned P2PKH recipient taking the whole value.
struct TrackedLockFixture {
    _manager: Arc<PlatformWalletManager<NoopTestPersister>>,
    wallet: Arc<PlatformWallet>,
    platform: PlatformAddressWallet,
    addresses: BTreeMap<PlatformAddress, Option<Credits>>,
    out_point: OutPoint,
}

async fn tracked_lock_fixture_on(
    sdk: dash_sdk::Sdk,
    funding_type: AssetLockFundingType,
    status: AssetLockStatus,
) -> TrackedLockFixture {
    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let address = wallet
        .platform()
        .next_unused_receive_address(PlatformPaymentAccountKey {
            account: ChildIndex::ZERO,
            key_class: ChildIndex::ZERO,
        })
        .await
        .unwrap();
    let transaction = fixtures::transaction(3, vec![], vec![]);
    let out_point = OutPoint::new(transaction.txid(), 0);
    let proof =
        (status != AssetLockStatus::Built).then_some(AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 42,
            out_point,
        }));
    wallet
        .wallet_manager()
        .write()
        .await
        .info_mut(&wallet_id)
        .tracked_asset_locks
        .insert(
            out_point,
            TrackedAssetLock {
                operation_id: None,
                out_point,
                transaction,
                account_index: 0,
                funding_type,
                identity_index: 0,
                amount: 1_000_000,
                status,
                proof,
                shielded_recipient: (funding_type
                    == AssetLockFundingType::AssetLockShieldedAddressTopUp)
                    .then_some([9; SHIELDED_RECIPIENT_SIZE]),
                identity_recipient: None,
                minimum_recipient_credits: None,
                platform_address_recipients: None,
            },
        );
    let platform = platform_address_wallet_in(
        Arc::new(sdk),
        Arc::clone(wallet.wallet_manager()),
        wallet_id,
    );
    TrackedLockFixture {
        _manager: manager,
        wallet,
        platform,
        addresses: BTreeMap::from([(address, None)]),
        out_point,
    }
}

async fn tracked_lock_fixture(
    funding_type: AssetLockFundingType,
    status: AssetLockStatus,
) -> TrackedLockFixture {
    tracked_lock_fixture_on(cold_mock_sdk_on_network_at(15), funding_type, status).await
}

impl TrackedLockFixture {
    async fn generic_resume(&self) -> WalletResult<PlatformAddressChangeSet> {
        Box::pin(self.platform.fund_from_asset_lock(
            AssetLockFunding::FromExistingAssetLock {
                out_point: self.out_point,
                consume_invitation_voucher: false,
            },
            0,
            self.addresses.clone(),
            vec![],
            &NullAddressSigner,
            &NullAssetLockSigner,
            None,
            None,
        ))
        .await
    }

    async fn shielded_remainder(&self) -> WalletResult<PlatformAddressChangeSet> {
        Box::pin(self.platform.fund_from_shielded_remainder_asset_lock(
            self.out_point,
            0,
            self.addresses.clone(),
            &NullAddressSigner,
            &NullAssetLockSigner,
            None,
        ))
        .await
    }

    async fn tracked_status(&self) -> Option<AssetLockStatus> {
        let wm = self.wallet.wallet_manager().read().await;
        wm.get_wallet_info(&self.wallet.wallet_id())
            .and_then(|info| info.tracked_asset_locks.get(&self.out_point))
            .map(|lock| lock.status.clone())
    }
}

fn reached_resume(result: WalletResult<PlatformAddressChangeSet>) -> bool {
    let Err(error) = result else {
        return false;
    };
    assert_ne!(error.payment_delivery(), PaymentDelivery::NotSent);
    matches!(
        error.dispatched_source(),
        PlatformWalletError::AssetLockTransaction(_)
    )
}

#[tokio::test]
async fn should_refuse_a_shielded_lock_on_the_generic_address_funding_resume() {
    let fixture = tracked_lock_fixture(
        AssetLockFundingType::AssetLockShieldedAddressTopUp,
        AssetLockStatus::ChainLocked,
    )
    .await;
    match fixture.generic_resume().await {
        Err(PlatformWalletError::AssetLockFundingMismatch {
            expected_funding_type: AssetLockFundingType::AssetLockAddressTopUp,
            actual_funding_type: AssetLockFundingType::AssetLockShieldedAddressTopUp,
            ..
        }) => {}
        other => panic!("expected AssetLockFundingMismatch, got {other:?}"),
    }
}

#[tokio::test]
async fn should_admit_a_shielded_lock_into_the_resume_from_the_shielded_remainder_entry_point() {
    let fixture = tracked_lock_fixture(
        AssetLockFundingType::AssetLockShieldedAddressTopUp,
        AssetLockStatus::ChainLocked,
    )
    .await;
    let result = fixture.shielded_remainder().await;
    assert!(reached_resume(result));
    assert_eq!(
        fixture.tracked_status().await,
        Some(AssetLockStatus::ChainLocked)
    );
}

#[tokio::test]
async fn should_treat_every_other_role_as_the_generic_resume_does_from_the_shielded_remainder_entry_point(
) {
    for funding_type in [
        AssetLockFundingType::IdentityRegistration,
        AssetLockFundingType::IdentityTopUp,
        AssetLockFundingType::IdentityTopUpNotBound,
        AssetLockFundingType::IdentityInvitation,
    ] {
        let fixture = tracked_lock_fixture(funding_type, AssetLockStatus::ChainLocked).await;
        for result in [
            fixture.generic_resume().await,
            fixture.shielded_remainder().await,
        ] {
            assert_matches!(
                    result,
                    Err(PlatformWalletError::AssetLockFundingMismatch {
                        actual_funding_type,
                        ..
                    }) if actual_funding_type == funding_type);
        }
    }

    let fixture = tracked_lock_fixture(
        AssetLockFundingType::AssetLockAddressTopUp,
        AssetLockStatus::ChainLocked,
    )
    .await;
    assert!(reached_resume(fixture.generic_resume().await));
    assert!(reached_resume(fixture.shielded_remainder().await));
}

#[tokio::test]
async fn should_refuse_a_wallet_drain_lock_from_the_shielded_remainder_entry_point() {
    for status in [AssetLockStatus::Built, AssetLockStatus::ChainLocked] {
        let fixture = tracked_lock_fixture(
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            status.clone(),
        )
        .await;
        fixture
            .wallet
            .wallet_manager()
            .write()
            .await
            .get_wallet_info_mut(&fixture.wallet.wallet_id())
            .unwrap()
            .tracked_asset_locks
            .get_mut(&fixture.out_point)
            .unwrap()
            .operation_id = Some([7; 16]);

        let error = fixture.shielded_remainder().await.unwrap_err();

        assert_matches!(
            error,
            PlatformWalletError::AssetLockFundingMismatch {
                expected_funding_type: AssetLockFundingType::AssetLockAddressTopUp,
                actual_funding_type: AssetLockFundingType::AssetLockShieldedAddressTopUp,
                ..
            }
        );
        assert_eq!(fixture.tracked_status().await, Some(status));
    }
}

#[tokio::test]
async fn should_refuse_a_shielded_lock_this_wallet_did_not_build_from_the_shielded_remainder_entry_point(
) {
    for status in [
        AssetLockStatus::Broadcast,
        AssetLockStatus::InstantSendLocked,
        AssetLockStatus::ChainLocked,
    ] {
        let fixture = tracked_lock_fixture(
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            status.clone(),
        )
        .await;
        fixture
            .wallet
            .wallet_manager()
            .write()
            .await
            .get_wallet_info_mut(&fixture.wallet.wallet_id())
            .unwrap()
            .tracked_asset_locks
            .get_mut(&fixture.out_point)
            .unwrap()
            .shielded_recipient = None;

        let error = fixture.shielded_remainder().await.unwrap_err();

        assert_matches!(
            error,
            PlatformWalletError::AssetLockFundingMismatch {
                expected_funding_type: AssetLockFundingType::AssetLockAddressTopUp,
                actual_funding_type: AssetLockFundingType::AssetLockShieldedAddressTopUp,
                ..
            }
        );
        assert_eq!(fixture.tracked_status().await, Some(status));
    }
}

#[tokio::test]
async fn should_not_claim_nothing_was_sent_when_a_resumed_lock_is_refused_for_its_recipient() {
    let mut fixture = tracked_lock_fixture(
        AssetLockFundingType::AssetLockShieldedAddressTopUp,
        AssetLockStatus::ChainLocked,
    )
    .await;
    fixture.addresses = BTreeMap::from([(p2pkh(0xEE), None)]);
    let shielded_remainder = fixture.shielded_remainder().await;

    let mut generic = tracked_lock_fixture(
        AssetLockFundingType::AssetLockAddressTopUp,
        AssetLockStatus::ChainLocked,
    )
    .await;
    generic.addresses = BTreeMap::from([(p2pkh(0xEE), None)]);
    let generic_resume = generic.generic_resume().await;

    for result in [shielded_remainder, generic_resume] {
        let error = result.unwrap_err();
        assert_ne!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::AddressNotFound(_)
        );
    }
    assert_eq!(
        fixture.tracked_status().await,
        Some(AssetLockStatus::ChainLocked)
    );
}

#[tokio::test]
async fn should_refuse_a_consumed_lock_from_the_shielded_remainder_entry_point() {
    for status in [AssetLockStatus::Consumed, AssetLockStatus::DrainCompleted] {
        let fixture = tracked_lock_fixture(
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            status.clone(),
        )
        .await;
        match fixture.shielded_remainder().await {
            Err(error @ PlatformWalletError::AssetLockAlreadyConsumed(out_point)) => {
                assert_eq!(out_point, fixture.out_point);
                assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
            }
            other => panic!("expected AssetLockAlreadyConsumed for {status:?}, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn should_refuse_an_untracked_lock_from_the_shielded_remainder_entry_point() {
    let fixture = tracked_lock_fixture(
        AssetLockFundingType::AssetLockShieldedAddressTopUp,
        AssetLockStatus::ChainLocked,
    )
    .await;
    fixture
        .wallet
        .wallet_manager()
        .write()
        .await
        .get_wallet_info_mut(&fixture.wallet.wallet_id())
        .unwrap()
        .tracked_asset_locks
        .remove(&fixture.out_point);
    assert_matches!(
        fixture.shielded_remainder().await,
        Err(PlatformWalletError::AssetLockNotTracked(out_point))
            if out_point == fixture.out_point);
}

#[tokio::test]
async fn should_refuse_a_p2pkh_recipient_before_resuming_a_shielded_lock_without_claiming_nothing_was_sent(
) {
    let sdk = SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    let fixture = tracked_lock_fixture_on(
        sdk,
        AssetLockFundingType::AssetLockShieldedAddressTopUp,
        AssetLockStatus::ChainLocked,
    )
    .await;

    let error = fixture.shielded_remainder().await.unwrap_err();

    assert_refused_as_deprecated_on_a_resume(&error, &fixture).await;
    assert_eq!(
        fixture.tracked_status().await,
        Some(AssetLockStatus::ChainLocked)
    );
}

#[tokio::test]
async fn should_not_broadcast_a_built_shielded_lock_for_a_recipient_the_network_refuses() {
    let fixture = tracked_lock_fixture_on(
        cold_mock_sdk_on_network_at(16),
        AssetLockFundingType::AssetLockShieldedAddressTopUp,
        AssetLockStatus::Built,
    )
    .await;

    let error = fixture.shielded_remainder().await.unwrap_err();

    assert_refused_as_deprecated_on_a_resume(&error, &fixture).await;
    assert_eq!(fixture.tracked_status().await, Some(AssetLockStatus::Built));
}

async fn assert_refused_as_deprecated_on_a_resume(
    error: &PlatformWalletError,
    fixture: &TrackedLockFixture,
) {
    assert_ne!(error.payment_delivery(), PaymentDelivery::NotSent);
    let PlatformWalletError::Sdk(source) = error.dispatched_source() else {
        panic!("expected the SDK's consensus refusal, got {error:?}");
    };
    assert_matches!(
            source.consensus_error(),
            Some(ConsensusError::BasicError(
                BasicError::DeprecatedPlatformAddressTypeError(refused)
            )) if fixture.addresses.contains_key(refused.address()));
}

#[test]
fn rejects_empty_address_infos_for_non_empty_recipients() {
    let mut addresses = BTreeMap::new();
    addresses.insert(p2pkh(1), None);
    let address_infos: AddressInfos = AddressInfos::new();
    let err = validate_address_infos_complete(&addresses, &address_infos).unwrap_err();
    let msg = format!("{}", err);
    assert!(
        msg.contains("returned no address infos"),
        "unexpected error: {msg}"
    );
}

#[test]
fn rejects_recipient_with_none_address_info() {
    let mut addresses = BTreeMap::new();
    addresses.insert(p2pkh(1), None);
    let mut address_infos: AddressInfos = AddressInfos::new();
    address_infos.insert(p2pkh(1), None);
    let err = validate_address_infos_complete(&addresses, &address_infos).unwrap_err();
    let msg = format!("{}", err);
    assert!(
        msg.contains("omitted usable AddressInfo"),
        "unexpected: {msg}"
    );
}

#[test]
fn rejects_recipient_absent_from_address_infos() {
    let mut addresses = BTreeMap::new();
    addresses.insert(p2pkh(1), Some(500));
    addresses.insert(p2pkh(2), None);
    let mut address_infos: AddressInfos = AddressInfos::new();
    address_infos.insert(p2pkh(1), Some(info(p2pkh(1))));
    let err = validate_address_infos_complete(&addresses, &address_infos).unwrap_err();
    let msg = format!("{}", err);
    assert!(
        msg.contains("omitted usable AddressInfo"),
        "unexpected: {msg}"
    );
}

#[test]
fn accepts_every_recipient_with_some_address_info() {
    let mut addresses = BTreeMap::new();
    addresses.insert(p2pkh(1), Some(500));
    addresses.insert(p2pkh(2), None);
    let mut address_infos: AddressInfos = AddressInfos::new();
    address_infos.insert(p2pkh(1), Some(info(p2pkh(1))));
    address_infos.insert(p2pkh(2), Some(info(p2pkh(2))));
    validate_address_infos_complete(&addresses, &address_infos).unwrap();
}

fn large_instant_proof(amount: u64) -> AssetLockProof {
    use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
    use dpp::tests::fixtures::{
        instant_asset_lock_is_lock_fixture,
        instant_asset_lock_proof_transaction_fixture_with_inputs,
    };

    let mut transaction =
        instant_asset_lock_proof_transaction_fixture_with_inputs(None, Some(amount), 70);
    for input in &mut transaction.input {
        input.script_sig = dashcore::ScriptBuf::from_bytes(vec![0x30; 107]);
    }
    let mut lock = instant_asset_lock_is_lock_fixture(transaction.txid());
    lock.inputs = transaction
        .input
        .iter()
        .map(|i| i.previous_output)
        .collect();
    AssetLockProof::Instant(InstantAssetLockProof::new(lock, transaction, 0))
}

#[test]
fn should_reserve_archive_for_large_instant_proof() {
    use dashcore::consensus::serialize;
    let proof = large_instant_proof(100_000);
    let AssetLockProof::Instant(instant) = &proof else {
        unreachable!()
    };
    let proof_bytes =
        serialize(&instant.transaction).len() + serialize(&instant.instant_lock).len();
    assert!(proof_bytes > 10_000);
    let outputs = funding_outputs();
    let pv = PlatformVersion::latest();
    let reserve = address_funding_fee(&proof, &outputs, 0, pv).unwrap();
    assert!(
        reserve
            > 62_000_000 + proof_bytes as u64 * pv.fee_version.archive.transaction_credit_per_byte
    );
    let required = required_lock_duffs(&outputs, reserve).unwrap();
    assert!(needs_compact_funding_proof(&proof, &outputs, pv).unwrap());
    assert!(needs_compact_funding_proof(&large_instant_proof(required - 1), &outputs, pv).unwrap());
    assert!(!needs_compact_funding_proof(&large_instant_proof(required), &outputs, pv).unwrap());
    assert!(
        !needs_compact_funding_proof(&proof, &outputs, PlatformVersion::get(15).unwrap()).unwrap()
    );
    assert!(fresh_funding_minimum() < 100_000);
    assert_eq!(
        address_funding_fee(&proof, &outputs, 0, PlatformVersion::get(15).unwrap()).unwrap(),
        62_000_000
    );
}

#[test]
fn should_include_explicit_outputs_in_the_pv15_lock_floor() {
    let pv = PlatformVersion::get(15).unwrap();
    let outputs = BTreeMap::from([(p2pkh(1), Some(1_000_001)), (p2pkh(2), None)]);
    let funding = |amount_duffs| AssetLockFunding::FromWalletBalance {
        amount_duffs,
        account_index: 0,
        max_fee_duffs: None,
    };
    assert_matches!(
        enforce_asset_lock_amount_covers_address_funding_floor(funding(63_000), &outputs, pv),
        Err(PlatformWalletError::AssetLockInsufficientFunds {
            required: 63_001,
            ..
        })
    );
    enforce_asset_lock_amount_covers_address_funding_floor(funding(63_001), &outputs, pv).unwrap();
}

#[test]
fn should_skip_the_wait_when_even_the_compact_proof_is_too_expensive() {
    let pv = PlatformVersion::latest();
    let outputs = funding_outputs();
    let compact = address_funding_fee(&PlatformWallet::fallback_proof(), &outputs, 0, pv).unwrap();
    let minimum = required_lock_duffs(&outputs, compact).unwrap();
    assert!(!needs_compact_funding_proof(&large_instant_proof(minimum - 1), &outputs, pv).unwrap());
    assert!(needs_compact_funding_proof(&large_instant_proof(minimum), &outputs, pv).unwrap());
}

#[test]
fn should_propagate_invalid_address_funding_counts() {
    assert_matches!(
        minimum_address_funding_asset_lock_duffs(usize::MAX, PlatformVersion::latest()),
        Err(PlatformWalletError::InvalidParameter(_))
    );
}
