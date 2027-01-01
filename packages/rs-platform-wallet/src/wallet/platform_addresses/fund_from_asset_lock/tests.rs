use super::*;
use crate::{
    broadcast_outcome::test_sdks::cold_sdk_refusing_connections,
    changeset::{PersistenceErrorKind, SHIELDED_RECIPIENT_SIZE},
    test_support::{
        cold_mock_sdk_on_network_at, fund_test_platform_wallet, pinned_mock_sdk_on_network_at,
        platform_address_wallet_in, prelude::*, test_platform_wallet_manager,
        test_platform_wallet_manager_with, NoopTestPersister, P2pqkhStoringTestPersister,
        RecordingPersister, WalletSigner,
    },
    wallet::{
        asset_lock::tracked::{AssetLockStatus, TrackedAssetLock},
        platform_addresses::DEFAULT_P2PQKH_KEY_TYPE,
    },
    PaymentDelivery,
};
use dash_sdk::{
    dapi_grpc::platform::v0::ResponseMetadata,
    platform::transition::{
        batch::VerifiedTransactionReceipt, broadcast::StateBeforeBlockVerification,
        broadcast_request::BroadcastRequestForStateTransition,
    },
    query_types::AddressInfo,
    SdkBuilder,
};
use dpp::{
    consensus::{basic::BasicError, ConsensusError},
    identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof,
    prelude::AssetLockProof,
    state_transition::address_funding_from_asset_lock_transition::methods::AddressFundingFromAssetLockTransitionMethodsV0,
    state_transition::proof_result::StateTransitionProofGuarantee,
    state_transition::StateTransitionEstimatedFeeValidation,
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
    let reserve =
        address_funding_fee_reserve(0, outputs.len(), 0, PlatformVersion::latest()).unwrap();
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
        0,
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
        0,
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

/// A new lock of the smallest size meets what a node asks of the lock in every submission the
/// SDK's ChainLock retry makes, from the fee increase the caller chose on.
#[test]
fn should_cover_the_minimum_of_every_retry_from_protocol_version_16() {
    let outputs = funding_outputs();
    let amounts = outputs.values().flatten().sum::<Credits>();
    let smallest_lock = |increase, pv: &PlatformVersion| {
        let fee = address_funding_fee_reserve(0, outputs.len(), increase, pv).unwrap();
        let required = required_lock_duffs(&outputs, fee).unwrap();
        let funding = |amount_duffs| AssetLockFunding::FromWalletBalance {
            amount_duffs,
            account_index: 0,
            max_fee_duffs: None,
        };
        let held = |amount_duffs| {
            enforce_asset_lock_amount_covers_address_funding_floor(
                funding(amount_duffs),
                &outputs,
                increase,
                pv,
            )
        };
        assert!(held(required).is_ok());
        assert_matches!(
            held(required - 1),
            Err(PlatformWalletError::AssetLockInsufficientFunds { required: named, .. })
                if named == required);
        required * CREDITS_PER_DUFF
    };
    let latest = PlatformVersion::latest();
    for chosen in [0, 100] {
        let lock = smallest_lock(chosen, latest);
        for user_fee_increase in chosen..=highest_cl_height_retry_fee_increase(chosen) {
            let required = AddressFundingFromAssetLockTransition::V0(
                AddressFundingFromAssetLockTransitionV0 {
                    outputs: outputs.clone(),
                    user_fee_increase,
                    ..Default::default()
                },
            )
            .calculate_min_required_fee_with_user_fee_increase(latest)
            .unwrap();
            assert!(required > 62_000_000 || user_fee_increase == 0);
            assert!(lock >= required + amounts, "{lock} at {user_fee_increase}");
        }
    }

    let before = PlatformVersion::get(15).unwrap();
    assert_eq!(smallest_lock(100, before), smallest_lock(0, before));
}

#[test]
fn should_ask_for_the_compact_proof_by_the_chosen_fee_increase() {
    let pv = PlatformVersion::latest();
    let outputs = funding_outputs();
    let proof = |amount| large_instant_proof(amount);
    let fee = address_funding_fee(&proof(1), &outputs, 0, 0, pv).unwrap();
    let enough = required_lock_duffs(&outputs, fee).unwrap();

    assert!(!needs_compact_funding_proof(&proof(enough), &outputs, 0, pv).unwrap());
    assert!(needs_compact_funding_proof(&proof(enough), &outputs, 50, pv).unwrap());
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
        0,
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
        0,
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
        0,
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

/// The same pass-through for the third-party entry point, whose remainder output is the wallet's
/// own address. Its backend keeps the recipients, which an external funding requires.
#[tokio::test]
async fn should_report_the_built_lock_to_the_caller_of_fund_from_asset_lock_external() {
    let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::new(
        RecordingPersister::new()
            .attesting(PersistenceCapabilities::EXTERNAL_PLATFORM_ADDRESS_FUNDING),
    ))
    .await;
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

/// A network proven at a protocol version before address funding exists (it starts at 11) gets
/// no asset lock: the transition would be refused only after the Core funds were locked.
#[tokio::test]
async fn should_refuse_a_recipient_before_building_an_asset_lock_on_a_network_proven_before_address_funding(
) {
    let (error, _address, seen, tracked) =
        fund_own_p2pkh_address_on(cold_mock_sdk_on_network_at(10)).await;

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
    async fn generic_resume(&self) -> WalletResult<Written<PlatformAddressChangeSet>> {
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

    async fn shielded_remainder(&self) -> WalletResult<Written<PlatformAddressChangeSet>> {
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

fn reached_resume(result: WalletResult<Written<PlatformAddressChangeSet>>) -> bool {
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
    for status in [
        AssetLockStatus::Consumed,
        AssetLockStatus::DrainCompleted,
        AssetLockStatus::Refunded,
    ] {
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

/// A wallet on a backend attesting `capabilities`, holding 1 DASH, with its signer and an
/// external payment: 1,000,000 credits to a third party and the wallet's own next address as the
/// remainder. The network is proven at protocol version 15, which credits P2PKH addresses.
struct ExternalFunding {
    _manager: Arc<PlatformWalletManager<RecordingPersister>>,
    wallet: Arc<PlatformWallet>,
    persister: Arc<RecordingPersister>,
    signer: WalletSigner,
    recipients: BTreeMap<PlatformAddress, Option<Credits>>,
}

const EXTERNAL_PAYEE: u8 = 0x77;
const EXTERNAL_FUNDING_DUFFS: u64 = 5_000_000;

async fn external_funding_on(capabilities: PersistenceCapabilities) -> ExternalFunding {
    external_funding_over(RecordingPersister::new().attesting(capabilities)).await
}

async fn external_funding_over(persister: RecordingPersister) -> ExternalFunding {
    let persister = Arc::new(persister);
    let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::clone(&persister)).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    wallet.sdk().mock_verified_protocol_version(15).unwrap();
    let signer = fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 100_000_000).await;
    let remainder = wallet
        .platform()
        .next_unused_receive_address(PlatformPaymentAccountKey {
            account: ChildIndex::ZERO,
            key_class: ChildIndex::ZERO,
        })
        .await
        .unwrap();
    ExternalFunding {
        _manager: manager,
        wallet,
        persister,
        signer,
        recipients: BTreeMap::from([(remainder, None), (p2pkh(EXTERNAL_PAYEE), Some(1_000_000))]),
    }
}

impl ExternalFunding {
    /// Funds `recipients` from the wallet balance through the external entry point. Returns the
    /// error (the never-started SPV client sends nothing) and every lock the builder reported.
    async fn fund(
        &self,
        recipients: BTreeMap<PlatformAddress, Option<Credits>>,
    ) -> (PlatformWalletError, Vec<OutPoint>) {
        let seen = Mutex::new(Vec::new());
        let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);
        let error = self
            .wallet
            .platform()
            .fund_from_asset_lock_external(
                AssetLockFunding::FromWalletBalance {
                    amount_duffs: EXTERNAL_FUNDING_DUFFS,
                    account_index: 0,
                    max_fee_duffs: None,
                },
                0,
                recipients,
                &NullAddressSigner,
                &self.signer,
                None,
                Some(&observer),
            )
            .await
            .expect_err("the call cannot complete without Core or Platform");
        (error, seen.into_inner().unwrap())
    }

    /// The first changeset the backend was handed that stores a row for `out_point`.
    fn row_write(&self, out_point: &OutPoint) -> Option<PlatformWalletChangeSet> {
        self.persister.stored_changesets().into_iter().find(|cs| {
            cs.asset_locks
                .as_ref()
                .is_some_and(|locks| locks.asset_locks.contains_key(out_point))
        })
    }

    fn stored_lock_rows(&self) -> usize {
        self.persister
            .stored_changesets()
            .iter()
            .filter_map(|cs| cs.asset_locks.as_ref())
            .map(|locks| locks.asset_locks.len())
            .sum()
    }

    async fn tracked_locks(&self) -> usize {
        let wm = self.wallet.wallet_manager().read().await;
        wm.info(&self.wallet.wallet_id()).tracked_asset_locks.len()
    }
}

/// An external payment records its recipients on the lock's row, in one write with the funding
/// pool a resume signs with, and that write is committed before anything else is asked of the
/// backend: whatever the host's built-lock callback did with the outpoint, the wallet knows whom
/// the lock pays after a restart.
#[tokio::test]
async fn should_record_the_external_recipients_durably_before_the_lock_is_sent() {
    let funding =
        external_funding_on(PersistenceCapabilities::EXTERNAL_PLATFORM_ADDRESS_FUNDING).await;

    let (error, built) = funding.fund(funding.recipients.clone()).await;

    let [out_point] = built.as_slice() else {
        panic!("one lock is built: {error:?}");
    };
    let write = funding.row_write(out_point).expect("the row was stored");
    let row = &write.asset_locks.as_ref().unwrap().asset_locks[out_point];
    assert_eq!(
        row.platform_address_recipients,
        Some(PlatformAddressRecipients::new(funding.recipients.clone()).unwrap())
    );
    assert_eq!(
        row.funding_type,
        AssetLockFundingType::AssetLockAddressTopUp
    );
    assert_eq!(row.status, AssetLockStatus::Built);
    assert!(
        !write.account_address_pools.is_empty(),
        "the funding pool is in the row's own write"
    );
    let committed = funding.persister.committed(&funding.wallet.wallet_id());
    assert!(
        committed.iter().any(|cs| cs
            .asset_locks
            .as_ref()
            .is_some_and(|locks| locks.asset_locks.contains_key(out_point))),
        "the row was committed"
    );
}

/// An owned funding records no recipients, on the same backend.
#[tokio::test]
async fn should_record_no_recipients_for_an_owned_funding() {
    let funding =
        external_funding_on(PersistenceCapabilities::EXTERNAL_PLATFORM_ADDRESS_FUNDING).await;
    let mut owned = funding.recipients.clone();
    owned.retain(|_, amount| amount.is_none());
    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

    funding
        .wallet
        .platform()
        .fund_from_asset_lock(
            AssetLockFunding::FromWalletBalance {
                amount_duffs: EXTERNAL_FUNDING_DUFFS,
                account_index: 0,
                max_fee_duffs: None,
            },
            0,
            owned,
            vec![],
            &NullAddressSigner,
            &funding.signer,
            None,
            Some(&observer),
        )
        .await
        .expect_err("the call cannot complete without Core or Platform");

    let built = seen.into_inner().unwrap();
    let write = funding.row_write(&built[0]).expect("the row was stored");
    assert_eq!(
        write.asset_locks.as_ref().unwrap().asset_locks[&built[0]].platform_address_recipients,
        None
    );
}

/// A backend that would lose the recipients across a restart, or keep them apart from the lock's
/// row or its funding key, gets no external funding: nothing is built, stored or reported, the
/// refusal names what is missing, and it is `NotSent`, so the host corrects its setup and no lock
/// is waited for.
#[tokio::test]
async fn should_refuse_an_external_funding_on_a_backend_that_cannot_keep_its_recipients() {
    use PersistenceCapabilities as C;
    let without = |dropped: C| {
        C::from_bits_retain(C::EXTERNAL_PLATFORM_ADDRESS_FUNDING.bits() & !dropped.bits())
    };
    for (declared, missing) in [
        (C::NONE, "asset_lock_platform_address_recipients"),
        (
            C::IDENTITY_RECIPIENT_TOP_UP,
            "asset_lock_platform_address_recipients",
        ),
        (without(C::ATOMIC_CHANGESETS), "atomic_changesets"),
        // Every backend allowed to fund an external payment can also finish it: write its
        // row's status and restore it.
        (without(C::TRACKED_ASSET_LOCKS), "tracked_asset_locks"),
        (without(C::WALLET_RESTORE), "wallet_restore"),
        (
            without(C::ASSET_LOCK_FUNDING_INDICES),
            "asset_lock_funding_indices",
        ),
    ] {
        let funding = external_funding_on(declared).await;

        let (error, built) = funding.fund(funding.recipients.clone()).await;

        assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::Persistence(message) if message.contains(missing),
            "{missing}: {error:?}"
        );
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{missing}: {error:?}"
        );
        assert!(built.is_empty(), "{missing}: no lock was built");
        assert_eq!(funding.stored_lock_rows(), 0, "{missing}");
        assert_eq!(funding.tracked_locks().await, 0, "{missing}");
    }
}

/// A store opened read-only, as SQLite is to recover a damaged database, still declares all it
/// can restore. It takes no external payment, neither a new one nor a resumed one: Platform would
/// be paid and the row would load as pending again.
#[tokio::test]
async fn should_refuse_an_external_payment_on_a_read_only_store() {
    let read_only = || {
        RecordingPersister::new()
            .attesting(PersistenceCapabilities::EXTERNAL_PLATFORM_ADDRESS_FUNDING)
            .read_only()
    };
    let assert_refused = |error: &PlatformWalletError, delivery| {
        assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::Persistence(message) if message.contains("read-only"),
            "{error:?}"
        );
        assert_eq!(error.payment_delivery(), delivery, "{error:?}");
    };

    let funding = external_funding_over(read_only()).await;
    let (error, built) = funding.fund(funding.recipients.clone()).await;
    assert_refused(&error, PaymentDelivery::NotSent);
    assert!(built.is_empty());
    assert_eq!(funding.stored_lock_rows(), 0);
    assert_eq!(funding.tracked_locks().await, 0);

    let fixture = recorded_lock_fixture_over(read_only(), true).await;
    for refused in [
        fixture.recorded_resume().await,
        fixture.external_resume(fixture.recipients.clone()).await,
    ] {
        assert_refused(
            &refused.unwrap_err(),
            PaymentDelivery::LockHeld(fixture.out_point),
        );
        fixture.assert_untouched().await;
    }
}

/// A fresh funding refused for its recipients (no remainder, two remainders, a remainder the
/// account does not hold) or for an account the wallet does not have built and sent nothing: it
/// is `NotSent`, whatever the refusal's variant alone would read as, so the host corrects the
/// request instead of waiting for a payment that has no lock.
#[tokio::test]
async fn should_class_a_fresh_funding_refused_for_its_recipients_as_not_sent() {
    let funding =
        external_funding_on(PersistenceCapabilities::EXTERNAL_PLATFORM_ADDRESS_FUNDING).await;
    let payee = (p2pkh(EXTERNAL_PAYEE), Some(1_000_000));
    let own = *funding
        .recipients
        .iter()
        .find(|(_, amount)| amount.is_none())
        .unwrap()
        .0;
    let fund_on_account = |account: u32, recipients| {
        let funding = &funding;
        async move {
            let seen = Mutex::new(Vec::new());
            let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);
            let error = funding
                .wallet
                .platform()
                .fund_from_asset_lock_external(
                    AssetLockFunding::FromWalletBalance {
                        amount_duffs: EXTERNAL_FUNDING_DUFFS,
                        account_index: 0,
                        max_fee_duffs: None,
                    },
                    account,
                    recipients,
                    &NullAddressSigner,
                    &funding.signer,
                    None,
                    Some(&observer),
                )
                .await
                .unwrap_err();
            (error, seen.into_inner().unwrap())
        }
    };
    for (account, recipients, what) in [
        (0, BTreeMap::from([payee]), "no remainder"),
        (
            0,
            BTreeMap::from([(own, None), (p2pkh(0x7A), None)]),
            "two remainders",
        ),
        (
            0,
            BTreeMap::from([payee, (p2pkh(0x7A), None)]),
            "a remainder the account does not hold",
        ),
        (7, funding.recipients.clone(), "no such account"),
    ] {
        let (error, built) = fund_on_account(account, recipients).await;

        assert!(built.is_empty(), "{what}: a lock was built: {error:?}");
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{what}: {error:?}"
        );
        assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::AddressOperation(_)
                | PlatformWalletError::AddressNotFound(_)
                | PlatformWalletError::AddressSync(_),
            "{what}: {error:?}"
        );
        assert_eq!(funding.stored_lock_rows(), 0, "{what}");
    }
}

/// A recipient map DPP's structure rules refuse (an explicit output below the minimum, more
/// outputs than a transition takes) would be refused by the SDK only after the lock is broadcast,
/// stranding Core funds in a lock that recorded recipients pin to this map. It is refused before
/// any lock is built, as `NotSent`.
#[tokio::test]
async fn should_refuse_a_recipient_map_dpp_rejects_before_building_a_lock() {
    let limits = &LATEST_PLATFORM_VERSION.dpp.state_transitions;
    let min_output_amount = limits.address_funds.min_output_amount;
    let below_minimum = BTreeMap::from([(p2pkh(0xBB), Some(min_output_amount - 1))]);
    // As many explicit outputs as a transition takes, plus the remainder: one too many.
    let too_many: BTreeMap<_, _> = (0..limits.max_address_outputs)
        .map(|i| {
            let mut hash = [0xBB; 20];
            hash[..2].copy_from_slice(&i.to_be_bytes());
            (PlatformAddress::P2pkh(hash), Some(min_output_amount))
        })
        .collect();
    for (explicit, what) in [(below_minimum, "below minimum"), (too_many, "too many")] {
        let funding =
            external_funding_on(PersistenceCapabilities::EXTERNAL_PLATFORM_ADDRESS_FUNDING).await;
        let mut recipients = explicit;
        recipients.extend(
            funding
                .recipients
                .iter()
                .filter(|(_, amount)| amount.is_none())
                .map(|(address, amount)| (*address, *amount)),
        );

        let (error, built) = funding.fund(recipients).await;

        assert!(built.is_empty(), "{what}: a lock was built: {error:?}");
        let PlatformWalletError::Sdk(source) = error.dispatched_source() else {
            panic!("{what}: expected the SDK's consensus refusal, got {error:?}");
        };
        assert_matches!(
            source.consensus_error(),
            Some(ConsensusError::BasicError(
                BasicError::OutputBelowMinimumError(_)
                    | BasicError::TransitionOverMaxOutputsError(_)
            )),
            "{what}: {error:?}"
        );
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{what}: {error:?}"
        );
        assert_eq!(funding.stored_lock_rows(), 0, "{what}");
    }
}

/// The preflight validates the transition generation the submission would build at
/// `platform_version`; a generation this wallet cannot build is refused before the asset lock
/// exists instead of after it.
#[test]
fn should_refuse_a_funding_transition_generation_the_preflight_cannot_build() {
    let addresses = BTreeMap::from([(p2pqkh(0x0A), Some(1_000_000)), (p2pqkh(0xBB), None)]);
    let strategy = remainder_fee_strategy(&addresses).unwrap();

    let latest = PlatformVersion::latest();
    validate_funding_structure(&addresses, &strategy, latest)
        .expect("the generation the latest version selects validates");

    let mut unknown = latest.clone();
    unknown
        .dpp
        .state_transition_conversion_versions
        .address_funding_from_asset_lock_transition = 1;
    assert_matches!(
        validate_funding_structure(&addresses, &strategy, &unknown),
        Err(PlatformWalletError::Sdk(dash_sdk::Error::Protocol(
            ProtocolError::UnknownVersionMismatch { received: 1, .. }
        )))
    );
}

/// A wallet tracking one chain-locked Platform-address lock on a backend attesting
/// `capabilities`, as a restart finds an external payment whose Platform submit failed. The row
/// records `recipients` when given: a payment of 1,000,000 credits to a third party with the
/// wallet's own address as the remainder, unless the test replaces them.
struct RecordedLockFixture {
    _manager: Arc<PlatformWalletManager<RecordingPersister>>,
    wallet: Arc<PlatformWallet>,
    persister: Arc<RecordingPersister>,
    recipients: BTreeMap<PlatformAddress, Option<Credits>>,
    out_point: OutPoint,
}

async fn recorded_lock_fixture_on(
    capabilities: PersistenceCapabilities,
    records_recipients: bool,
) -> RecordedLockFixture {
    recorded_lock_fixture_over(
        RecordingPersister::new().attesting(capabilities),
        records_recipients,
    )
    .await
}

async fn recorded_lock_fixture_over(
    persister: RecordingPersister,
    records_recipients: bool,
) -> RecordedLockFixture {
    let ExternalFunding {
        _manager,
        wallet,
        persister,
        recipients,
        ..
    } = external_funding_over(persister).await;
    let transaction = fixtures::transaction(3, vec![], vec![]);
    let out_point = OutPoint::new(transaction.txid(), 0);
    wallet
        .wallet_manager()
        .write()
        .await
        .info_mut(&wallet.wallet_id())
        .tracked_asset_locks
        .insert(
            out_point,
            TrackedAssetLock {
                operation_id: None,
                out_point,
                transaction,
                account_index: 0,
                funding_type: AssetLockFundingType::AssetLockAddressTopUp,
                identity_index: 0,
                amount: 1_000_000,
                status: AssetLockStatus::ChainLocked,
                proof: Some(AssetLockProof::Chain(ChainAssetLockProof {
                    core_chain_locked_height: 42,
                    out_point,
                })),
                shielded_recipient: None,
                identity_recipient: None,
                minimum_recipient_credits: None,
                platform_address_recipients: records_recipients
                    .then(|| PlatformAddressRecipients::new(recipients.clone()).unwrap()),
            },
        );
    RecordedLockFixture {
        _manager,
        wallet,
        persister,
        recipients,
        out_point,
    }
}

async fn recorded_lock_fixture() -> RecordedLockFixture {
    recorded_lock_fixture_on(
        PersistenceCapabilities::EXTERNAL_PLATFORM_ADDRESS_FUNDING,
        true,
    )
    .await
}

impl RecordedLockFixture {
    fn resume(&self) -> AssetLockFunding {
        AssetLockFunding::FromExistingAssetLock {
            out_point: self.out_point,
            consume_invitation_voucher: false,
        }
    }

    async fn owned_resume(&self) -> WalletResult<Written<PlatformAddressChangeSet>> {
        let mut owned = self.recipients.clone();
        owned.retain(|_, amount| amount.is_none());
        Box::pin(self.wallet.platform().fund_from_asset_lock(
            self.resume(),
            0,
            owned,
            vec![],
            &NullAddressSigner,
            &NullAssetLockSigner,
            None,
            None,
        ))
        .await
    }

    async fn external_resume(
        &self,
        recipients: BTreeMap<PlatformAddress, Option<Credits>>,
    ) -> WalletResult<Written<PlatformAddressChangeSet>> {
        Box::pin(self.wallet.platform().fund_from_asset_lock_external(
            self.resume(),
            0,
            recipients,
            &NullAddressSigner,
            &NullAssetLockSigner,
            None,
            None,
        ))
        .await
    }

    async fn recorded_resume(&self) -> WalletResult<Written<PlatformAddressChangeSet>> {
        Box::pin(
            self.wallet
                .platform()
                .resume_platform_address_funding_to_recorded_recipients(
                    self.out_point,
                    &NullAddressSigner,
                    &NullAssetLockSigner,
                    None,
                ),
        )
        .await
    }

    async fn edit_row(&self, edit: impl FnOnce(&mut TrackedAssetLock)) {
        let mut wm = self.wallet.wallet_manager().write().await;
        edit(
            wm.info_mut(&self.wallet.wallet_id())
                .tracked_asset_locks
                .get_mut(&self.out_point)
                .unwrap(),
        );
    }

    /// The row is still tracked as it was: nothing was sent from it.
    async fn assert_untouched(&self) {
        let wm = self.wallet.wallet_manager().read().await;
        let row = &wm.info(&self.wallet.wallet_id()).tracked_asset_locks[&self.out_point];
        assert_eq!(row.status, AssetLockStatus::ChainLocked);
    }
}

/// After a restart, an external payment whose Platform submit failed cannot be resumed as an
/// owned funding (which would refund the sender), nor to other recipients: both are refused
/// before anything is submitted, naming the lock as held. The recorded recipients resume it,
/// named by the caller or read from the row.
#[tokio::test]
async fn should_resume_a_recorded_external_funding_only_to_its_recipients() {
    let fixture = recorded_lock_fixture().await;
    let recorded = PlatformAddressRecipients::new(fixture.recipients.clone()).unwrap();
    let mut redirected = fixture.recipients.clone();
    redirected.remove(&p2pkh(EXTERNAL_PAYEE));
    redirected.insert(p2pkh(EXTERNAL_PAYEE + 1), Some(1_000_000));

    for (refused, how) in [
        (fixture.owned_resume().await, "owned"),
        (fixture.external_resume(redirected).await, "redirected"),
    ] {
        let error = refused.expect_err(how);
        assert_matches!(
            &error,
            PlatformWalletError::AssetLockPlatformAddressRecipientMismatch {
                out_point,
                recorded: r,
            } if *out_point == fixture.out_point && **r == recorded,
            "{how}: {error:?}"
        );
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::LockHeld(fixture.out_point),
            "{how}"
        );
        fixture.assert_untouched().await;
    }

    assert!(reached_resume(
        fixture.external_resume(fixture.recipients.clone()).await
    ));
    assert!(reached_resume(fixture.recorded_resume().await));
}

/// A Platform-address lock that records no recipients (an owned funding, or an external one
/// tracked before recipients were recorded) is resumed as before by a caller that names the
/// payees: the wallet cannot tell the two apart, so which path resumes it is the host's call.
/// The resume that names none is refused: it pays only what a lock recorded.
#[tokio::test]
async fn should_resume_a_lock_without_recipients_to_the_payees_the_caller_names() {
    let fixture = recorded_lock_fixture_on(
        PersistenceCapabilities::EXTERNAL_PLATFORM_ADDRESS_FUNDING,
        false,
    )
    .await;

    assert!(reached_resume(fixture.owned_resume().await));
    assert!(reached_resume(
        fixture.external_resume(fixture.recipients.clone()).await
    ));

    let refused = fixture.recorded_resume().await.unwrap_err();
    assert_matches!(
        refused.dispatched_source(),
        PlatformWalletError::InvalidParameter(message) if message.contains("records no recipients"),
        "{refused:?}"
    );
    // The lock still holds the payment's Core funds: named as held, so the host resumes it to
    // the payees it saved rather than funding another.
    assert_eq!(
        refused.payment_delivery(),
        PaymentDelivery::LockHeld(fixture.out_point)
    );
    fixture.assert_untouched().await;
}

/// The resume to recorded recipients refuses a lock it cannot pay before anything is submitted:
/// one the wallet does not track, one of another funding type, a consumed one, and one whose
/// recorded remainder no platform payment account of the wallet holds.
#[tokio::test]
async fn should_refuse_a_recorded_recipients_resume_of_a_lock_it_cannot_pay() {
    let fixture = recorded_lock_fixture().await;

    fixture
        .edit_row(|row| row.funding_type = AssetLockFundingType::IdentityTopUp)
        .await;
    assert_matches!(
        fixture.recorded_resume().await,
        Err(PlatformWalletError::AssetLockFundingMismatch { .. })
    );

    fixture
        .edit_row(|row| {
            row.funding_type = AssetLockFundingType::AssetLockAddressTopUp;
            row.status = AssetLockStatus::Consumed;
        })
        .await;
    assert_matches!(
        fixture.recorded_resume().await,
        Err(PlatformWalletError::AssetLockAlreadyConsumed(out_point))
            if out_point == fixture.out_point
    );

    fixture
        .edit_row(|row| {
            row.status = AssetLockStatus::ChainLocked;
            row.platform_address_recipients = Some(
                PlatformAddressRecipients::new(BTreeMap::from([
                    (p2pkh(EXTERNAL_PAYEE), Some(1_000_000)),
                    (p2pkh(0x79), None),
                ]))
                .unwrap(),
            );
        })
        .await;
    let refused = fixture.recorded_resume().await.unwrap_err();
    assert_matches!(
        refused.dispatched_source(),
        PlatformWalletError::AddressNotFound(_),
        "{refused:?}"
    );
    assert_eq!(
        refused.payment_delivery(),
        PaymentDelivery::LockHeld(fixture.out_point)
    );
    fixture.assert_untouched().await;

    fixture
        .wallet
        .wallet_manager()
        .write()
        .await
        .info_mut(&fixture.wallet.wallet_id())
        .tracked_asset_locks
        .remove(&fixture.out_point);
    assert_matches!(
        fixture.recorded_resume().await,
        Err(PlatformWalletError::AssetLockNotTracked(out_point)) if out_point == fixture.out_point
    );
}

/// A resume to the recipients read from a row needs the row it claims to still record them. A
/// row that records the payees at the first read and is then recreated at the outpoint by an
/// owned funding (recording none) is refused at the claim, and one that records none already at
/// the first read is refused there: nothing is sent to the old payees either way, and the lock is
/// named as held.
#[tokio::test]
async fn should_refuse_old_payees_for_a_row_that_no_longer_records_them() {
    for recreated_after_the_first_check in [false, true] {
        let fixture = recorded_lock_fixture().await;
        let payees = PlatformAddressRecipients::new(fixture.recipients.clone()).unwrap();
        if !recreated_after_the_first_check {
            fixture
                .edit_row(|row| row.platform_address_recipients = None)
                .await;
        }
        let wallet_manager = Arc::clone(fixture.wallet.wallet_manager());
        let wallet_id = fixture.wallet.wallet_id();
        let out_point = fixture.out_point;
        // Between the first check and the claim.
        let recreate = move |seen: OutPoint| {
            assert_eq!(seen, out_point);
            let mut wm = wallet_manager
                .try_write()
                .expect("no manager lock is held between the two checks");
            wm.info_mut(&wallet_id)
                .tracked_asset_locks
                .get_mut(&out_point)
                .unwrap()
                .platform_address_recipients = None;
        };

        let refused = fixture
            .wallet
            .platform()
            .asset_locks
            .resolve_funding_with_authority(
                fixture.resume(),
                AssetLockFundingType::AssetLockAddressTopUp,
                0,
                Some(AssetLockRecipient::PlatformAddresses(payees)),
                ExistingLockAuthority::RecordedPlatformAddressRecipients,
                None,
                &NullAssetLockSigner,
                None,
                recreate,
            )
            .await
            .map(|_| ())
            .expect_err("the row no longer records the payees");

        assert_matches!(
            refused.dispatched_source(),
            PlatformWalletError::InvalidParameter(message)
                if message.contains("no longer records the recipients"),
            "recreated after the first check={recreated_after_the_first_check}: {refused:?}"
        );
        assert_eq!(
            refused.payment_delivery(),
            PaymentDelivery::LockHeld(out_point),
            "recreated after the first check={recreated_after_the_first_check}: {refused:?}"
        );
        fixture.assert_untouched().await;
    }
}

/// A resumed external payment is submitted only on a backend that can write the lock's row: one
/// that reads the recipients back but drops the row's writes would report the paid lock pending
/// after a restart. A backend allowed to fund one has the row writer (it is in the composite), so
/// this is a host that dropped it across a restart. The refusal comes before anything is
/// submitted, names what is missing and names the lock as held: it went out before, so it is
/// never `NotSent`.
#[tokio::test]
async fn should_refuse_to_resume_an_external_payment_on_a_backend_without_a_row_writer() {
    use PersistenceCapabilities as C;
    let fixture = recorded_lock_fixture_on(
        C::from_bits_retain(
            C::EXTERNAL_PLATFORM_ADDRESS_FUNDING.bits() & !C::TRACKED_ASSET_LOCKS.bits(),
        ),
        true,
    )
    .await;

    for refused in [
        fixture.recorded_resume().await,
        fixture.external_resume(fixture.recipients.clone()).await,
    ] {
        let refused = refused.unwrap_err();
        assert_matches!(
            refused.dispatched_source(),
            PlatformWalletError::Persistence(message) if message.contains("tracked_asset_locks"),
            "{refused:?}"
        );
        assert_eq!(
            refused.payment_delivery(),
            PaymentDelivery::LockHeld(fixture.out_point),
            "{refused:?}"
        );
        fixture.assert_untouched().await;
    }
    // An owned resume of a lock that records none needs no row writer, as before.
    fixture
        .edit_row(|row| row.platform_address_recipients = None)
        .await;
    assert!(reached_resume(fixture.owned_resume().await));
}

/// The account a resume to recorded recipients credits is the one holding the recorded
/// remainder address, of either address type the wallet funds; a remainder no account holds is
/// refused.
#[tokio::test]
async fn should_resolve_the_remainder_account_from_the_recorded_recipients() {
    let (manager, wallet_id) =
        test_platform_wallet_manager_with(Arc::new(P2pqkhStoringTestPersister)).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let out_point = OutPoint::null();
    let own_p2pkh = wallet
        .platform()
        .next_unused_receive_address(PlatformPaymentAccountKey {
            account: ChildIndex::ZERO,
            key_class: ChildIndex::ZERO,
        })
        .await
        .unwrap();
    let own_p2pqkh = wallet
        .platform()
        .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
        .await
        .unwrap();
    let paying = |remainder: PlatformAddress| {
        PlatformAddressRecipients::new(BTreeMap::from([
            (p2pqkh(EXTERNAL_PAYEE), Some(1_000_000)),
            (remainder, None),
        ]))
        .unwrap()
    };

    for own in [own_p2pkh, own_p2pqkh] {
        assert_eq!(
            wallet
                .platform()
                .account_holding_remainder(&out_point, &paying(own))
                .await
                .unwrap(),
            0,
            "{own:?}"
        );
    }
    for foreign in [p2pkh(0x79), p2pqkh(0x79)] {
        assert_matches!(
            wallet
                .platform()
                .account_holding_remainder(&out_point, &paying(foreign))
                .await,
            Err(PlatformWalletError::AddressNotFound(_)),
            "{foreign:?}"
        );
    }
}

/// What an external funding's host declares, and the post-quantum addresses a refund goes to.
fn refundable_capabilities() -> PersistenceCapabilities {
    PersistenceCapabilities::from_bits_retain(
        PersistenceCapabilities::EXTERNAL_PLATFORM_ADDRESS_FUNDING.bits()
            | PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES.bits(),
    )
}

impl RecordedLockFixture {
    fn recorded(&self) -> PlatformAddressRecipients {
        PlatformAddressRecipients::new(self.recipients.clone()).unwrap()
    }

    /// The network activates protocol version 16, which credits no P2PKH address.
    fn upgrade_network(&self) {
        self.wallet
            .sdk()
            .mock_verified_protocol_version(16)
            .unwrap();
    }

    async fn unpayable(&self) -> WalletResult<Option<PlatformAddressRecipients>> {
        self.wallet
            .platform()
            .unpayable_external_funding_recipients(self.out_point)
            .await
    }

    async fn refund(
        &self,
        confirmed: &PlatformAddressRecipients,
    ) -> WalletResult<Written<PlatformAddressChangeSet>> {
        Box::pin(self.wallet.platform().refund_unpayable_external_funding(
            self.out_point,
            confirmed,
            &NullAddressSigner,
            &NullAssetLockSigner,
            None,
        ))
        .await
    }
}

/// The payment decision D-64 is about: DASH locked for a P2PKH payee at protocol version 15, the
/// app stopped before Platform was asked, and resumed once the network runs version 16. The
/// recorded payee can no longer be credited, so after the user's confirmation the whole lock goes
/// to the wallet's own post-quantum address, and that is the only thing broadcast.
#[tokio::test(flavor = "multi_thread")]
async fn should_refund_a_payment_locked_at_version_15_to_the_sender_at_version_16() {
    let funding = external_funding_on(refundable_capabilities()).await;
    let (error, built) = funding.fund(funding.recipients.clone()).await;
    let [out_point] = built.as_slice() else {
        panic!("one lock is built: {error:?}");
    };
    let write = funding.row_write(out_point).expect("the row was stored");
    let row = write.asset_locks.unwrap().asset_locks[out_point].clone();
    let proof = AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: 42,
        out_point: *out_point,
    });
    funding
        .wallet
        .wallet_manager()
        .write()
        .await
        .info_mut(&funding.wallet.wallet_id())
        .tracked_asset_locks
        .insert(
            *out_point,
            TrackedAssetLock {
                operation_id: None,
                out_point: *out_point,
                transaction: row.transaction.clone(),
                account_index: row.account_index,
                funding_type: row.funding_type,
                identity_index: row.identity_index,
                amount: row.amount_duffs,
                status: AssetLockStatus::ChainLocked,
                proof: Some(proof.clone()),
                shielded_recipient: None,
                identity_recipient: None,
                minimum_recipient_credits: None,
                platform_address_recipients: row.platform_address_recipients.clone(),
            },
        );
    let platform = funding.wallet.platform();
    assert_eq!(
        platform
            .unpayable_external_funding_recipients(*out_point)
            .await
            .unwrap(),
        None,
        "the payment can be made at version 15"
    );

    funding
        .wallet
        .sdk()
        .mock_verified_protocol_version(16)
        .unwrap();
    let confirmed = platform
        .unpayable_external_funding_recipients(*out_point)
        .await
        .unwrap()
        .expect("version 16 credits no P2PKH payee");
    assert_eq!(confirmed.as_map(), &funding.recipients);
    let own = platform
        .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
        .await
        .unwrap();
    let error = Box::pin(platform.refund_unpayable_external_funding(
        *out_point,
        &confirmed,
        &NullAddressSigner,
        &funding.signer,
        None,
    ))
    .await
    .expect_err("the mock network answers no broadcast");
    assert_ne!(error.payment_delivery(), PaymentDelivery::NotSent);

    let (_, path) = platform
        .asset_locks
        .resume_asset_lock(out_point, None)
        .await
        .unwrap();
    let mut sdk = funding.wallet.sdk().clone();
    let mut sent_with = Vec::new();
    for outputs in [
        BTreeMap::from([(own, None)]),
        funding.recipients.clone(),
        BTreeMap::from([(p2pqkh(0x79), None)]),
    ] {
        let strategy = remainder_fee_strategy(&outputs).unwrap();
        let transition = AddressFundingFromAssetLockTransition::try_from_asset_lock_with_signers(
            proof.clone(),
            &path,
            BTreeMap::new(),
            outputs,
            strategy,
            &NullAddressSigner,
            &funding.signer,
            0,
            sdk.version(),
        )
        .await
        .unwrap();
        let broadcast = transition.broadcast_request_for_state_transition().unwrap();
        sent_with.push(sdk.mock().request_count(&broadcast).await > 0);
    }
    assert_eq!(
        sent_with,
        [true, false, false],
        "only the refund to the wallet's own address is broadcast: {error:?}"
    );
}

/// While Platform still credits the recorded addresses the lock pays them or no one: there is
/// nothing to refund, and a refund is refused with the lock held and unsent, also to a caller
/// that names the recorded recipients.
#[tokio::test]
async fn should_refuse_to_refund_a_payment_the_network_can_still_make() {
    let fixture = recorded_lock_fixture_on(refundable_capabilities(), true).await;

    assert_eq!(fixture.unpayable().await.unwrap(), None);
    let refused = fixture.refund(&fixture.recorded()).await.unwrap_err();

    assert_matches!(
        refused.dispatched_source(),
        PlatformWalletError::AssetLockPlatformAddressRecipientMismatch { recorded, .. }
            if **recorded == fixture.recorded(),
        "{refused:?}"
    );
    assert_eq!(
        refused.payment_delivery(),
        PaymentDelivery::LockHeld(fixture.out_point)
    );
    fixture.assert_untouched().await;
}

/// An address type the network does not have yet can be paid later, so it makes no payment
/// refundable; one it still credits does not either.
#[tokio::test]
async fn should_not_call_a_post_quantum_payment_unpayable_before_or_after_version_16() {
    let fixture = recorded_lock_fixture_on(refundable_capabilities(), true).await;
    let post_quantum = PlatformAddressRecipients::new(BTreeMap::from([
        (p2pqkh(EXTERNAL_PAYEE), Some(1_000_000)),
        (p2pqkh(0x79), None),
    ]))
    .unwrap();
    fixture
        .edit_row(|row| row.platform_address_recipients = Some(post_quantum))
        .await;

    assert_eq!(fixture.unpayable().await.unwrap(), None, "version 15");
    fixture.upgrade_network();
    assert_eq!(fixture.unpayable().await.unwrap(), None, "version 16");
}

/// The user confirmed that certain payees will not be paid: a refund that names others than the
/// lock records, by address or by amount, is refused with the lock held and unsent.
#[tokio::test]
async fn should_refuse_a_refund_for_other_recipients_than_the_lock_recorded() {
    let fixture = recorded_lock_fixture_on(refundable_capabilities(), true).await;
    fixture.upgrade_network();
    let mut other_payee = fixture.recipients.clone();
    other_payee.remove(&p2pkh(EXTERNAL_PAYEE));
    other_payee.insert(p2pkh(EXTERNAL_PAYEE + 1), Some(1_000_000));
    let mut other_amount = fixture.recipients.clone();
    other_amount.insert(p2pkh(EXTERNAL_PAYEE), Some(1_000_001));

    for confirmed in [other_payee, other_amount] {
        let confirmed = PlatformAddressRecipients::new(confirmed).unwrap();
        let refused = fixture.refund(&confirmed).await.unwrap_err();
        assert_matches!(
            refused.dispatched_source(),
            PlatformWalletError::AssetLockPlatformAddressRecipientMismatch { recorded, .. }
                if **recorded == fixture.recorded(),
            "{refused:?}"
        );
        assert_eq!(
            refused.payment_delivery(),
            PaymentDelivery::LockHeld(fixture.out_point)
        );
        fixture.assert_untouched().await;
    }
    assert!(reached_resume(fixture.refund(&fixture.recorded()).await));
}

/// A refund goes to a post-quantum address the wallet already derived. Without one it is refused
/// with the lock held: as an address to derive where the backend can store it, so the host hands
/// the wallet its seed, and as unsupported storage where the seed would not help.
#[tokio::test]
async fn should_refuse_a_refund_without_an_own_post_quantum_address() {
    let underived = recorded_lock_fixture_on(refundable_capabilities(), true).await;
    *underived.wallet.platform().p2pqkh_book_mut() = Default::default();
    let cannot_store = recorded_lock_fixture().await;

    for (fixture, stores_them) in [(underived, true), (cannot_store, false)] {
        fixture.upgrade_network();
        let refused = fixture.refund(&fixture.recorded()).await.unwrap_err();
        match refused.dispatched_source() {
            PlatformWalletError::AddressNotFound(_) => assert!(stores_them, "{refused:?}"),
            PlatformWalletError::P2pqkhAddressStorageUnsupported => {
                assert!(!stores_them, "{refused:?}")
            }
            _ => panic!("{refused:?}"),
        }
        assert_eq!(
            refused.payment_delivery(),
            PaymentDelivery::LockHeld(fixture.out_point)
        );
        fixture.assert_untouched().await;
    }
}

/// What a wait for an address funding of `address` returned: the proved balance, and the receipt
/// of the transition's inclusion when the node sent one.
fn waited_for(
    address: PlatformAddress,
    receipt_code: Option<u32>,
) -> TypedWaitResult<AddressInfos> {
    TypedWaitResult {
        value: AddressInfos::from_iter([(address, Some(info(address)))]),
        guarantee: StateTransitionProofGuarantee::AffectedState,
        owner_balance: None,
        metadata: ResponseMetadata {
            height: 42,
            ..Default::default()
        },
        receipt: receipt_code.map(|code| VerifiedTransactionReceipt {
            block_height: 42,
            code,
            gas_used: 0,
        }),
        state_before_block: StateBeforeBlockVerification::NotInResponse,
    }
}

/// The evidence a funding returns when `waited` is what its wait returned: that wait, whole,
/// under the funding's step.
fn evidence_of(waited: TypedWaitResult<AddressInfos>) -> WriteEvidence {
    WriteEvidence::waited(
        WriteStep::AddressFundingFromAssetLock,
        split_typed_wait(waited).1,
    )
}

/// The proof of an address funding shows a balance, which someone else's payment to the same
/// address could have made. A refund gives its lock up only when a verified receipt shows that it
/// executed, and the row then says the recorded recipients were not paid; without one, or with
/// the receipt of a paid refusal, the lock is kept and the call is maybe sent.
#[tokio::test]
async fn should_give_up_a_refunded_lock_only_when_the_refund_is_proved_to_have_executed() {
    for (receipt_code, executed) in [(None, false), (Some(10_501), false), (Some(0), true)] {
        let fixture = recorded_lock_fixture_on(refundable_capabilities(), true).await;
        fixture.upgrade_network();
        let platform = fixture.wallet.platform();
        let own = platform
            .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
            .await
            .unwrap();
        let recorded = fixture.recorded();

        let settled = platform
            .settle_address_funding(
                RecipientOwnership::RefundOf(&recorded),
                Some(fixture.out_point),
                &BTreeMap::from([(own, None)]),
                waited_for(own, receipt_code),
            )
            .await;

        let row = {
            let wm = fixture.wallet.wallet_manager().read().await;
            wm.info(&fixture.wallet.wallet_id()).tracked_asset_locks[&fixture.out_point].clone()
        };
        if executed {
            assert_eq!(
                settled.expect("the refund executed").evidence,
                evidence_of(waited_for(own, receipt_code))
            );
            assert_eq!(row.status, AssetLockStatus::Refunded);
            assert_eq!(row.platform_address_recipients, Some(recorded));
        } else {
            let error = settled.unwrap_err();
            assert_matches!(
                error.dispatched_source(),
                PlatformWalletError::Sdk(dash_sdk::Error::ExecutionNotProved(_)),
                "{receipt_code:?}: {error:?}"
            );
            assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
            fixture.assert_untouched().await;
        }
    }
}

impl RecordedLockFixture {
    /// Settles a refund to the wallet's own address that a verified receipt shows executed.
    async fn settle_proved_refund(&self) -> WalletResult<Written<PlatformAddressChangeSet>> {
        let platform = self.wallet.platform();
        let own = platform
            .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
            .await
            .unwrap();
        platform
            .settle_address_funding(
                RecipientOwnership::RefundOf(&self.recorded()),
                Some(self.out_point),
                &BTreeMap::from([(own, None)]),
                waited_for(own, Some(0)),
            )
            .await
    }

    async fn status(&self) -> AssetLockStatus {
        let wm = self.wallet.wallet_manager().read().await;
        wm.info(&self.wallet.wallet_id()).tracked_asset_locks[&self.out_point]
            .status
            .clone()
    }

    /// The last status of the lock's row the store committed.
    fn committed_status(&self) -> Option<AssetLockStatus> {
        self.persister
            .committed(&self.wallet.wallet_id())
            .iter()
            .filter_map(|cs| cs.asset_locks.as_ref()?.asset_locks.get(&self.out_point))
            .map(|row| row.status.clone())
            .next_back()
    }
}

/// Nothing can show later what a used lock was used for, so a proved refund whose record does not
/// reach the store is an error, not a success. The lock is final meanwhile, and calling again
/// stores the record without sending anything.
#[tokio::test]
async fn should_store_an_executed_refund_on_a_second_call_when_the_first_store_failed() {
    let fixture = recorded_lock_fixture_on(refundable_capabilities(), true).await;
    fixture.upgrade_network();
    let recorded = fixture.recorded();
    fixture
        .persister
        .refuse_stores(Some(PersistenceErrorKind::Fatal));

    for refused in [
        fixture.settle_proved_refund().await,
        fixture.refund(&recorded).await,
    ] {
        let refused = refused.unwrap_err();
        assert_matches!(
            refused.dispatched_source(),
            PlatformWalletError::Persistence(message) if message.contains("could not be stored"),
            "{refused:?}"
        );
        assert_eq!(refused.payment_delivery(), PaymentDelivery::MaybeSent);
        assert_eq!(fixture.status().await, AssetLockStatus::Refunded);
        assert_ne!(fixture.committed_status(), Some(AssetLockStatus::Refunded));
    }

    fixture.persister.refuse_stores(None);
    // `NullAssetLockSigner` panics when it is asked to sign: nothing is submitted. The call
    // that only stores the record sent no transition and waited for none: no step.
    let stored = fixture.refund(&recorded).await.unwrap();
    assert_eq!(stored.evidence, WriteEvidence::none());
    assert_eq!(stored.value, PlatformAddressChangeSet::default());
    assert_eq!(fixture.committed_status(), Some(AssetLockStatus::Refunded));
    assert_matches!(
        fixture.refund(&recorded).await,
        Err(PlatformWalletError::AssetLockAlreadyConsumed(out_point))
            if out_point == fixture.out_point
    );
}

/// Refused for now, the record of a refund is still an error to the caller, and it reaches the
/// store with the wallet's next write even if the user never asks for the refund again.
#[tokio::test]
async fn should_store_a_refund_refused_for_now_with_the_next_write() {
    let fixture = recorded_lock_fixture_on(refundable_capabilities(), true).await;
    fixture.upgrade_network();
    fixture
        .persister
        .refuse_stores(Some(PersistenceErrorKind::Transient));

    let refused = fixture.settle_proved_refund().await.unwrap_err();
    assert_eq!(refused.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_ne!(fixture.committed_status(), Some(AssetLockStatus::Refunded));

    fixture.persister.refuse_stores(None);
    fixture.wallet.persister().settle().unwrap();
    assert_eq!(fixture.committed_status(), Some(AssetLockStatus::Refunded));
    fixture.refund(&fixture.recorded()).await.unwrap();
}

/// The balance a refund credited can be read from Platform again and its receipt cannot, so the
/// refund is recorded also when the balance could not be stored.
#[tokio::test]
async fn should_record_an_executed_refund_whose_balance_could_not_be_stored() {
    let fixture = recorded_lock_fixture_on(refundable_capabilities(), true).await;
    fixture.upgrade_network();
    fixture
        .persister
        .fail_next_store(PersistenceErrorKind::Fatal);

    let refunded = fixture.settle_proved_refund().await.unwrap();

    assert_eq!(fixture.committed_status(), Some(AssetLockStatus::Refunded));
    assert_eq!(refunded.evidence.steps().len(), 1);
    assert!(refunded
        .evidence
        .wait_of(WriteStep::AddressFundingFromAssetLock)
        .is_some_and(|wait| wait.is_execution_proved()));
    assert_eq!(
        fixture
            .wallet
            .platform()
            .p2pqkh_addresses_awaiting_storage()
            .len(),
        1,
        "the balance is written again with the next one"
    );
}

/// A payment that went through ends as `Consumed`, never as `Refunded`, and as before it does not
/// need a receipt.
#[tokio::test]
async fn should_record_a_paid_external_funding_as_consumed() {
    let fixture = recorded_lock_fixture().await;
    let payee = p2pkh(EXTERNAL_PAYEE);

    let paid = fixture
        .wallet
        .platform()
        .settle_address_funding(
            RecipientOwnership::ExternalExplicitOutputs,
            Some(fixture.out_point),
            &BTreeMap::from([(payee, Some(1_000))]),
            waited_for(payee, None),
        )
        .await
        .unwrap();

    // The evidence is the wait's as it came: here one with no receipt.
    assert_eq!(paid.evidence, evidence_of(waited_for(payee, None)));
    let wm = fixture.wallet.wallet_manager().read().await;
    assert_eq!(
        wm.info(&fixture.wallet.wallet_id()).tracked_asset_locks[&fixture.out_point].status,
        AssetLockStatus::Consumed
    );
}

/// A funding whose proved balance could not be stored keeps its lock unconsumed, and succeeds
/// all the same: Platform took it. It returns the evidence of its wait on that path too.
#[tokio::test]
async fn should_return_the_evidence_of_a_funding_whose_balance_could_not_be_stored() {
    let fixture = recorded_lock_fixture_on(refundable_capabilities(), true).await;
    fixture.upgrade_network();
    let platform = fixture.wallet.platform();
    let own = platform
        .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
        .await
        .unwrap();
    fixture
        .persister
        .fail_next_store(PersistenceErrorKind::Fatal);

    let funded = platform
        .settle_address_funding(
            RecipientOwnership::AllOwned,
            Some(fixture.out_point),
            &BTreeMap::from([(own, None)]),
            waited_for(own, Some(0)),
        )
        .await
        .unwrap();

    assert_eq!(funded.evidence, evidence_of(waited_for(own, Some(0))));
    fixture.assert_untouched().await;
}

/// A refund takes only an unconsumed external funding that recorded its recipients, on a backend
/// that writes the lock's row, as the resume does. A lock without recipients may be an owned
/// funding or an older payment, which the wallet cannot tell apart, so it is not refundable here.
#[tokio::test]
async fn should_refuse_to_refund_a_lock_the_resume_refuses() {
    use PersistenceCapabilities as C;
    let fixture = recorded_lock_fixture_on(refundable_capabilities(), true).await;
    fixture.upgrade_network();
    let recorded = fixture.recorded();

    fixture
        .edit_row(|row| row.platform_address_recipients = None)
        .await;
    for refused in [
        fixture.unpayable().await.map(|_| ()),
        fixture.refund(&recorded).await.map(|_| ()),
    ] {
        let refused = refused.unwrap_err();
        assert_matches!(
            refused.dispatched_source(),
            PlatformWalletError::InvalidParameter(message)
                if message.contains("records no recipients"),
            "{refused:?}"
        );
        assert_eq!(
            refused.payment_delivery(),
            PaymentDelivery::LockHeld(fixture.out_point)
        );
    }
    fixture
        .edit_row(|row| {
            row.platform_address_recipients = Some(recorded.clone());
            row.funding_type = AssetLockFundingType::IdentityTopUp;
        })
        .await;
    assert_matches!(
        fixture.refund(&recorded).await,
        Err(PlatformWalletError::AssetLockFundingMismatch { .. })
    );
    fixture
        .edit_row(|row| {
            row.funding_type = AssetLockFundingType::AssetLockAddressTopUp;
        })
        .await;
    for used in [AssetLockStatus::Consumed, AssetLockStatus::Refunded] {
        fixture.edit_row(|row| row.status = used).await;
        assert_matches!(
            fixture.refund(&recorded).await,
            Err(PlatformWalletError::AssetLockAlreadyConsumed(out_point))
                if out_point == fixture.out_point
        );
    }

    let no_row_writer = recorded_lock_fixture_on(
        C::from_bits_retain(refundable_capabilities().bits() & !C::TRACKED_ASSET_LOCKS.bits()),
        true,
    )
    .await;
    no_row_writer.upgrade_network();
    let refused = no_row_writer
        .refund(&no_row_writer.recorded())
        .await
        .unwrap_err();
    assert_matches!(
        refused.dispatched_source(),
        PlatformWalletError::Persistence(message) if message.contains("tracked_asset_locks"),
        "{refused:?}"
    );
    no_row_writer.assert_untouched().await;
}

/// Whether the payment can still be made is read from a verified answer of the network. When
/// there is none, nothing is refunded and the lock stays held.
#[tokio::test]
async fn should_refuse_a_refund_when_the_network_version_cannot_be_verified() {
    let fixture = recorded_lock_fixture_on(refundable_capabilities(), true).await;
    let (sdk, _port) = cold_sdk_refusing_connections();
    let platform = platform_address_wallet_in(
        Arc::new(sdk),
        Arc::clone(fixture.wallet.wallet_manager()),
        fixture.wallet.wallet_id(),
    );

    let refused = Box::pin(platform.refund_unpayable_external_funding(
        fixture.out_point,
        &fixture.recorded(),
        &NullAddressSigner,
        &NullAssetLockSigner,
        None,
    ))
    .await
    .unwrap_err();

    assert_matches!(
        refused.dispatched_source(),
        PlatformWalletError::Sdk(
            dash_sdk::Error::DapiClientError(_) | dash_sdk::Error::NoAvailableAddressesToRetry(_)
        ),
        "{refused:?}"
    );
    assert_eq!(
        refused.payment_delivery(),
        PaymentDelivery::LockHeld(fixture.out_point)
    );
    fixture.assert_untouched().await;
}

/// Every output of a refund is the wallet's own, an explicit amount as well as the remainder.
#[test]
fn should_hold_every_output_of_a_refund_to_the_wallets_own_addresses() {
    let recorded = PlatformAddressRecipients::new(BTreeMap::from([(p2pkh(1), None)])).unwrap();
    let refund = RecipientOwnership::RefundOf(&recorded);
    let to_a_stranger = BTreeMap::from([(p2pqkh(1), None), (p2pqkh(9), Some(500))]);

    assert_matches!(
        validate_recipient_map(&to_a_stranger, refund, 0, owned(&[1])),
        Err(PlatformWalletError::AddressNotFound(_))
    );
    validate_recipient_map(
        &to_a_stranger,
        RecipientOwnership::ExternalExplicitOutputs,
        0,
        owned(&[1]),
    )
    .expect("an external funding may pay a stranger");
    validate_recipient_map(&to_a_stranger, refund, 0, owned(&[1, 9])).unwrap();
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
    let reserve = address_funding_fee(&proof, &outputs, 0, 0, pv).unwrap();
    assert!(
        reserve
            > 62_000_000 + proof_bytes as u64 * pv.fee_version.archive.transaction_credit_per_byte
    );
    let required = required_lock_duffs(&outputs, reserve).unwrap();
    assert!(needs_compact_funding_proof(&proof, &outputs, 0, pv).unwrap());
    assert!(
        needs_compact_funding_proof(&large_instant_proof(required - 1), &outputs, 0, pv).unwrap()
    );
    assert!(!needs_compact_funding_proof(&large_instant_proof(required), &outputs, 0, pv).unwrap());
    assert!(
        !needs_compact_funding_proof(&proof, &outputs, 0, PlatformVersion::get(15).unwrap())
            .unwrap()
    );
    assert!(fresh_funding_minimum() < 100_000);
    assert_eq!(
        address_funding_fee(&proof, &outputs, 0, 0, PlatformVersion::get(15).unwrap()).unwrap(),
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
        enforce_asset_lock_amount_covers_address_funding_floor(funding(63_000), &outputs, 0, pv),
        Err(PlatformWalletError::AssetLockInsufficientFunds {
            required: 63_001,
            ..
        })
    );
    enforce_asset_lock_amount_covers_address_funding_floor(funding(63_001), &outputs, 0, pv)
        .unwrap();
}

#[test]
fn should_skip_the_wait_when_even_the_compact_proof_is_too_expensive() {
    let pv = PlatformVersion::latest();
    let outputs = funding_outputs();
    let compact =
        address_funding_fee(&PlatformWallet::fallback_proof(), &outputs, 0, 0, pv).unwrap();
    let minimum = required_lock_duffs(&outputs, compact).unwrap();
    assert!(
        !needs_compact_funding_proof(&large_instant_proof(minimum - 1), &outputs, 0, pv).unwrap()
    );
    assert!(needs_compact_funding_proof(&large_instant_proof(minimum), &outputs, 0, pv).unwrap());
}

#[test]
fn should_propagate_invalid_address_funding_counts() {
    assert_matches!(
        minimum_address_funding_asset_lock_duffs(usize::MAX, PlatformVersion::latest()),
        Err(PlatformWalletError::InvalidParameter(_))
    );
}
