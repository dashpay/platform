use super::*;
use crate::broadcast_outcome::test_sdks::cold_sdk_refusing_connections;
use crate::changeset::SHIELDED_RECIPIENT_SIZE;
use crate::test_support::{
    cold_mock_sdk_on_network_at, fund_test_platform_wallet, pinned_mock_sdk_on_network_at,
    platform_address_wallet_in, test_platform_wallet_manager, test_platform_wallet_manager_with,
    NoopTestPersister, P2pqkhStoringTestPersister,
};
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
use crate::wallet::platform_addresses::DEFAULT_P2PQKH_KEY_TYPE;
use crate::wallet::PlatformWallet;
use crate::{PaymentDelivery, PlatformWalletManager};
use dash_sdk::query_types::AddressInfo;
use dash_sdk::SdkBuilder;
use dashcore::{Network, Transaction};
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::prelude::AssetLockProof;
use dpp::version::LATEST_PLATFORM_VERSION;
use key_wallet::account::account_collection::PlatformPaymentAccountKey;
use std::sync::{Arc, Mutex};

#[derive(Debug)]
struct NullAddressSigner;

#[async_trait::async_trait]
impl Signer<PlatformAddress> for NullAddressSigner {
    async fn sign(
        &self,
        _key: &PlatformAddress,
        _data: &[u8],
    ) -> Result<dpp::platform_value::BinaryData, dpp::ProtocolError> {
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

/// Ownership oracle standing in for
/// `ManagedPlatformAccount::contains_platform_address`: the byte
/// tags in `owned` are the addresses the sender's account holds.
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
) -> Result<(), PlatformWalletError> {
    validate_recipient_map(addresses, ownership, 0, owned(owned_tags))
}

/// Legacy behaviour is untouched: an explicit-amount output the
/// sender does not own is still rejected before anything is
/// broadcast. This is the safety property that motivated adding a
/// second entry point rather than relaxing this one.
#[test]
fn all_owned_rejects_external_explicit_recipient() {
    let mut addresses = BTreeMap::new();
    addresses.insert(p2pkh(0xBB), Some(500)); // Bob — not ours
    addresses.insert(p2pkh(0xAA), None); // our change
    let err = check(&addresses, RecipientOwnership::AllOwned, &[0xAA])
        .expect_err("legacy mode must reject a third-party recipient");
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
    check(&addresses, RecipientOwnership::AllOwned, &[0xAA, 0xAB])
        .expect("fully-owned set must pass in legacy mode");
}

/// The feature: Alice pays Bob an exact amount and keeps the
/// remainder on an address of her own.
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
    .expect("external explicit recipient with owned remainder must pass");
}

/// Multiple third-party payees in a single asset lock are fine —
/// consensus places no cap on output count beyond the versioned
/// maximum, and none of them need to be ours.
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
    .expect("multiple external recipients must pass");
}

/// The one ownership rule the external variant keeps: change comes
/// home. A caller bug that put the third party in the remainder
/// slot would hand them the WHOLE lock value, not the intended
/// payment, so this stays a hard error.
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
    .expect_err("an unowned remainder must be rejected");
    let msg = format!("{err}");
    assert!(
        matches!(err, PlatformWalletError::AddressNotFound(_)),
        "expected AddressNotFound, got: {msg}"
    );
    assert!(
        msg.contains("Remainder (change) address"),
        "the error must name the remainder output: {msg}"
    );
}

/// A recipient set with no owned address at all still fails on the
/// remainder rule — there is no path to "send everything away".
#[test]
fn external_rejects_when_nothing_is_owned() {
    let mut addresses = BTreeMap::new();
    addresses.insert(p2pkh(0xBB), Some(500));
    addresses.insert(p2pkh(0xCC), None);
    check(&addresses, RecipientOwnership::ExternalExplicitOutputs, &[])
        .expect_err("a wholly-external recipient set must be rejected");
}

#[test]
fn rejects_p2sh_recipient_in_both_modes() {
    // P2SH explicit output, owned remainder. Rejected even in the
    // external mode, where ownership would otherwise not matter —
    // the address-type restriction is orthogonal to ownership and
    // relaxing it is a separate follow-up.
    let mut addresses = BTreeMap::new();
    addresses.insert(PlatformAddress::P2sh([0xBB; 20]), Some(500));
    addresses.insert(p2pkh(0xAA), None);
    for ownership in [
        RecipientOwnership::AllOwned,
        RecipientOwnership::ExternalExplicitOutputs,
    ] {
        let err = check(&addresses, ownership, &[0xAA])
            .expect_err("P2SH recipients must be rejected in every mode");
        assert!(
            format!("{err}").contains("Only P2PKH and P2PQKH addresses are supported"),
            "{ownership:?}: unexpected error: {err}"
        );
    }
}

/// The key-set type is refused like the script type, whoever owns what.
#[test]
fn rejects_p2pqsh_recipient_in_both_modes() {
    let mut addresses = BTreeMap::new();
    addresses.insert(PlatformAddress::P2pqsh([0xBB; 32]), Some(500));
    addresses.insert(p2pqkh(0xAA), None);
    for ownership in [
        RecipientOwnership::AllOwned,
        RecipientOwnership::ExternalExplicitOutputs,
    ] {
        let err = check(&addresses, ownership, &[0xAA, 0xBB])
            .expect_err("P2PQSH recipients must be rejected in every mode");
        assert!(
            format!("{err}").contains("Only P2PKH and P2PQKH addresses are supported"),
            "{ownership:?}: unexpected error: {err}"
        );
    }
}

/// A P2PQKH recipient follows the ownership rules a P2PKH one does: the remainder is
/// the sender's in both modes, and an explicit output is too unless the mode lets it
/// be anyone's.
#[test]
fn holds_a_p2pqkh_recipient_to_the_ownership_rules() {
    let mut own = BTreeMap::new();
    own.insert(p2pqkh(0xAA), None);
    for ownership in [
        RecipientOwnership::AllOwned,
        RecipientOwnership::ExternalExplicitOutputs,
    ] {
        check(&own, ownership, &[0xAA]).expect("the sender's own P2PQKH remainder");
        let err = check(&own, ownership, &[]).expect_err("a remainder that is not ours");
        assert!(
            format!("{err}").contains("Remainder (change) address P2PQKH("),
            "{ownership:?}: unexpected error: {err}"
        );
    }

    // An explicit P2PQKH output of someone else, with our remainder of either kind.
    for remainder in [p2pqkh(0xAA), p2pkh(0xAA)] {
        let mut addresses = BTreeMap::new();
        addresses.insert(p2pqkh(0xBB), Some(500));
        addresses.insert(remainder, None);
        check(
            &addresses,
            RecipientOwnership::ExternalExplicitOutputs,
            &[0xAA],
        )
        .expect("an external explicit P2PQKH recipient");
        let err = check(&addresses, RecipientOwnership::AllOwned, &[0xAA])
            .expect_err("legacy mode must reject a third-party recipient");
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
        let err = check(&addresses, ownership, &[0xAA, 0xBB])
            .expect_err("a recipient set with no remainder must be rejected");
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
        let err = check(&addresses, ownership, &[0xAA, 0xBB])
            .expect_err("two remainders must be rejected");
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
        let err =
            check(&addresses, ownership, &[]).expect_err("an empty recipient map must be rejected");
        assert!(
            format!("{err}").contains("at least one recipient address"),
            "unexpected error: {err}"
        );
    }
}

/// The consensus contract this whole flow hangs on:
/// `ReduceOutput(i)` is resolved by consensus against the outputs
/// `BTreeMap`'s key order (`PlatformAddress`'s derived `Ord`), and
/// `remainder_fee_strategy` must name the `None` output's position
/// in exactly that order.
///
/// Both arrangements are pinned, because the hazard is asymmetric:
/// a caller computing the index from its own array order happens to
/// be right whenever the remainder is also first lexicographically,
/// and silently wrong otherwise. The second case below is the one a
/// list-order index gets wrong — with a third-party payee in the set
/// it would charge the fee to the payee's explicit amount instead of
/// the sender's change.
#[test]
fn remainder_fee_strategy_targets_the_remainder_output() {
    let alice = p2pkh(0x0A);
    let bob = p2pkh(0xBB);
    let carol = p2pkh(0xCC);

    // Case 1: the remainder sorts FIRST. Caller-supplied insertion
    // order deliberately lists it LAST.
    let mut addresses = BTreeMap::new();
    addresses.insert(bob, Some(500));
    addresses.insert(carol, Some(700));
    addresses.insert(alice, None);

    let keys: Vec<PlatformAddress> = addresses.keys().copied().collect();
    assert_eq!(
        keys,
        vec![alice, bob, carol],
        "BTreeMap must order by PlatformAddress's derived Ord"
    );

    let strategy = remainder_fee_strategy(&addresses).expect("one remainder");
    assert_eq!(strategy, vec![AddressFundsFeeStrategyStep::ReduceOutput(0)]);

    // Case 2: the remainder sorts LAST while the caller listed it
    // FIRST — the arrangement a naive array-position index gets
    // wrong (it would answer 0 and charge the fee to Alice's payee
    // output).
    let mut addresses = BTreeMap::new();
    addresses.insert(carol, None);
    addresses.insert(alice, Some(500));
    addresses.insert(bob, Some(700));

    let strategy = remainder_fee_strategy(&addresses).expect("one remainder");
    assert_eq!(strategy, vec![AddressFundsFeeStrategyStep::ReduceOutput(2)]);

    // Resolve the emitted index the way consensus does and confirm
    // it lands on the `None` bucket, not on a payee.
    let keys: Vec<PlatformAddress> = addresses.keys().copied().collect();
    let AddressFundsFeeStrategyStep::ReduceOutput(index) = strategy[0] else {
        panic!("expected a ReduceOutput step");
    };
    assert_eq!(keys[index as usize], carol);
    assert_eq!(addresses[&keys[index as usize]], None);
}

/// The remainder sitting in the MIDDLE of the lexicographic order —
/// an index that is neither 0 nor `len - 1`, so it cannot be
/// produced by an off-by-one or a "first"/"last" shortcut.
#[test]
fn remainder_fee_strategy_handles_a_middle_remainder() {
    let mut addresses = BTreeMap::new();
    addresses.insert(p2pkh(0xCC), Some(700));
    addresses.insert(p2pkh(0x0A), Some(500));
    addresses.insert(p2pkh(0xBB), None);
    addresses.insert(p2pkh(0xDD), Some(900));

    let strategy = remainder_fee_strategy(&addresses).expect("one remainder");
    assert_eq!(strategy, vec![AddressFundsFeeStrategyStep::ReduceOutput(1)]);

    let keys: Vec<PlatformAddress> = addresses.keys().copied().collect();
    assert_eq!(addresses[&keys[1]], None);
}

/// P2SH sorts after every P2PKH (variant discriminant first), which
/// is part of the ordering contract even though the pre-flight
/// rejects P2SH recipients today. Pinned directly on the ordering
/// helper so the rule survives any future relaxation of the
/// address-type restriction.
#[test]
fn remainder_fee_strategy_orders_p2pkh_before_p2sh() {
    let mut addresses = BTreeMap::new();
    addresses.insert(PlatformAddress::P2sh([0x01; 20]), Some(500));
    addresses.insert(p2pkh(0xFF), None);

    let keys: Vec<PlatformAddress> = addresses.keys().copied().collect();
    assert_eq!(keys, vec![p2pkh(0xFF), PlatformAddress::P2sh([0x01; 20])]);

    let strategy = remainder_fee_strategy(&addresses).expect("one remainder");
    assert_eq!(strategy, vec![AddressFundsFeeStrategyStep::ReduceOutput(0)]);
}

/// No remainder at all is a typed error, never a panic and never a
/// silent `ReduceOutput(0)` aimed at whichever payee sorts first.
#[test]
fn remainder_fee_strategy_rejects_a_map_with_no_remainder() {
    let mut addresses = BTreeMap::new();
    addresses.insert(p2pkh(0x0A), Some(500));
    addresses.insert(p2pkh(0xBB), Some(700));

    let err = remainder_fee_strategy(&addresses).expect_err("no remainder must be rejected");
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
fn address_funding_floor_uses_current_dpp_min_fee_for_output_count() {
    assert_eq!(
        minimum_address_funding_asset_lock_duffs(1, LATEST_PLATFORM_VERSION),
        56_000
    );
    assert_eq!(
        minimum_address_funding_asset_lock_duffs(2, LATEST_PLATFORM_VERSION),
        62_000
    );
}

#[test]
fn fresh_asset_lock_floor_rejects_undersized_exact_amount() {
    let required = minimum_address_funding_asset_lock_duffs(2, LATEST_PLATFORM_VERSION);
    let funding = AssetLockFunding::FromWalletBalance {
        amount_duffs: required - 1,
        account_index: 0,
        max_fee_duffs: None,
    };

    let err =
        enforce_asset_lock_amount_covers_address_funding_floor(funding, 2, LATEST_PLATFORM_VERSION)
            .expect_err("fresh asset lock below the admission floor must be rejected");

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
    let required = minimum_address_funding_asset_lock_duffs(2, LATEST_PLATFORM_VERSION);
    let funding = AssetLockFunding::FromWalletBalance {
        amount_duffs: required,
        account_index: 0,
        max_fee_duffs: None,
    };

    let funding =
        enforce_asset_lock_amount_covers_address_funding_floor(funding, 2, LATEST_PLATFORM_VERSION)
            .expect("DPP rejects only amounts below the admission floor");

    assert!(matches!(
        funding,
        AssetLockFunding::FromWalletBalance {
            amount_duffs,
            account_index: 0,
            max_fee_duffs: None,
        } if amount_duffs == required
    ));
}

#[test]
fn address_funding_floor_is_installed_for_fresh_drain_builds() {
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingAccount;

    let required = minimum_address_funding_asset_lock_duffs(2, LATEST_PLATFORM_VERSION);
    let funding = AssetLockFunding::DrainAccountBalance {
        account: AssetLockFundingAccount::Bip44 {
            account_index: ChildIndex::ZERO,
        },
        minimum_lock_duffs: None,
    };

    let funding =
        enforce_asset_lock_amount_covers_address_funding_floor(funding, 2, LATEST_PLATFORM_VERSION)
            .expect("drain builds should be floored before broadcast");

    match funding {
        AssetLockFunding::DrainAccountBalance {
            minimum_lock_duffs, ..
        } => assert_eq!(minimum_lock_duffs, Some(required)),
        other => panic!("expected DrainAccountBalance, got {other:?}"),
    }
}

#[test]
fn address_funding_floor_preserves_higher_fresh_drain_floor() {
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingAccount;

    let required = minimum_address_funding_asset_lock_duffs(2, LATEST_PLATFORM_VERSION);
    let higher_floor = required + 1;
    let funding = AssetLockFunding::DrainAccountBalance {
        account: AssetLockFundingAccount::Bip44 {
            account_index: ChildIndex::ZERO,
        },
        minimum_lock_duffs: Some(higher_floor),
    };

    let funding =
        enforce_asset_lock_amount_covers_address_funding_floor(funding, 2, LATEST_PLATFORM_VERSION)
            .expect("caller-supplied drain floors should survive when stricter");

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

    let funding =
        enforce_asset_lock_amount_covers_address_funding_floor(funding, 2, LATEST_PLATFORM_VERSION)
            .expect("existing locks are resumed rather than pre-sized");

    assert!(matches!(
        funding,
        AssetLockFunding::FromExistingAssetLock {
            out_point,
            consume_invitation_voucher: false
        } if out_point == dashcore::OutPoint::null()
    ));
}

#[tokio::test]
async fn fund_from_asset_lock_rejects_underfloor_fresh_lock_before_broadcast() {
    let (manager, wallet_id) = crate::test_support::test_platform_wallet_manager().await;
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet handle");
    // A P2PKH recipient is creditable on a network shown below protocol version 16.
    wallet
        .sdk()
        .mock_verified_protocol_version(15)
        .expect("a mock SDK");
    let address = wallet
        .platform()
        .next_unused_receive_address(
            key_wallet::account::account_collection::PlatformPaymentAccountKey {
                account: ChildIndex::ZERO,
                key_class: ChildIndex::ZERO,
            },
        )
        .await
        .expect("owned platform payment address");
    let required = minimum_address_funding_asset_lock_duffs(1, LATEST_PLATFORM_VERSION);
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
        .expect_err("underfloor fresh asset lock must fail before broadcast");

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

/// The public entry point hands its `on_asset_lock_built` to the lock
/// builder: the caller hears the outpoint of the lock it built, here one
/// the never-started SPV client refuses to send, so the lock is untracked
/// again when the call fails.
#[tokio::test]
async fn should_report_the_built_lock_to_the_caller_of_fund_from_asset_lock() {
    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet handle");
    // A P2PKH recipient is creditable on a network shown below protocol version 16.
    wallet
        .sdk()
        .mock_verified_protocol_version(15)
        .expect("a mock SDK");
    let signer = fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 10_000_000).await;
    let address = wallet
        .platform()
        .next_unused_receive_address(PlatformPaymentAccountKey {
            account: ChildIndex::ZERO,
            key_class: ChildIndex::ZERO,
        })
        .await
        .expect("owned platform payment address");
    let mut addresses = BTreeMap::new();
    addresses.insert(address, None);
    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

    let error = wallet
        .platform()
        .fund_from_asset_lock(
            AssetLockFunding::FromWalletBalance {
                amount_duffs: minimum_address_funding_asset_lock_duffs(1, LATEST_PLATFORM_VERSION),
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
        .expect_err("a lock the SPV client refuses to send must fail the call");

    let seen = seen.into_inner().unwrap();
    assert_eq!(seen.len(), 1, "{error:?}");
    let wm = wallet.wallet_manager().read().await;
    let info = wm.get_wallet_info(&wallet_id).expect("wallet registered");
    assert!(!info.tracked_asset_locks.contains_key(&seen[0]));
}

/// The same pass-through for the third-party entry point, whose
/// remainder output is the wallet's own address.
#[tokio::test]
async fn should_report_the_built_lock_to_the_caller_of_fund_from_asset_lock_external() {
    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet handle");
    wallet
        .sdk()
        .mock_verified_protocol_version(15)
        .expect("a mock SDK");
    let signer = fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 10_000_000).await;
    let address = wallet
        .platform()
        .next_unused_receive_address(PlatformPaymentAccountKey {
            account: ChildIndex::ZERO,
            key_class: ChildIndex::ZERO,
        })
        .await
        .expect("owned platform payment address");
    let mut addresses = BTreeMap::new();
    addresses.insert(address, None);
    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

    let error = wallet
        .platform()
        .fund_from_asset_lock_external(
            AssetLockFunding::FromWalletBalance {
                amount_duffs: minimum_address_funding_asset_lock_duffs(1, LATEST_PLATFORM_VERSION),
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
        .expect_err("a lock the SPV client refuses to send must fail the call");

    let seen = seen.into_inner().unwrap();
    assert_eq!(seen.len(), 1, "{error:?}");
    let wm = wallet.wallet_manager().read().await;
    let info = wm.get_wallet_info(&wallet_id).expect("wallet registered");
    assert!(!info.tracked_asset_locks.contains_key(&seen[0]));
}

/// Funds the wallet's own first platform-payment address, a P2PKH one, from a fresh lock
/// of the wallet's balance, on `sdk`. Returns the call's error, the recipient, the
/// outpoints the lock builder reported, and whether any asset lock is tracked afterwards.
async fn fund_own_p2pkh_address_on(
    sdk: dash_sdk::Sdk,
) -> (PlatformWalletError, PlatformAddress, Vec<OutPoint>, bool) {
    fund_own_address_on(sdk, false).await
}

/// As [`fund_own_p2pkh_address_on`], for the wallet's own first `P2pqkh` address, one of
/// those derived when the wallet was registered.
async fn fund_own_p2pqkh_address_on(
    sdk: dash_sdk::Sdk,
) -> (PlatformWalletError, PlatformAddress, Vec<OutPoint>, bool) {
    fund_own_address_on(sdk, true).await
}

async fn fund_own_address_on(
    sdk: dash_sdk::Sdk,
    post_quantum: bool,
) -> (PlatformWalletError, PlatformAddress, Vec<OutPoint>, bool) {
    // A wallet holds `P2pqkh` addresses only on a backend that stores them.
    let (manager, wallet_id) =
        test_platform_wallet_manager_with(Arc::new(P2pqkhStoringTestPersister)).await;
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet handle");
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
            .expect("owned platform payment address")
    };
    assert_eq!(address.is_p2pqkh(), post_quantum, "{address}");
    assert_eq!(address.is_p2pkh(), !post_quantum, "{address}");
    // The floor of the newest version the SDK may build at, which covers the older ones.
    let amount_duffs = minimum_address_funding_asset_lock_duffs(1, PlatformVersion::latest())
        .max(minimum_address_funding_asset_lock_duffs(1, sdk.version()));
    let platform = platform_address_wallet_in(
        Arc::new(sdk),
        Arc::clone(wallet.wallet_manager()),
        wallet_id,
    );
    // The handle on `sdk` is a new one: it is handed the addresses the registered
    // wallet holds.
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
        !wm.get_wallet_info(&wallet_id)
            .expect("wallet registered")
            .tracked_asset_locks
            .is_empty()
    };
    (error, address, seen.into_inner().unwrap(), tracked)
}

/// At the latest protocol version a P2PKH address may not be credited, so funding one
/// from a fresh asset lock is refused before any lock is built or broadcast: Core funds
/// are never locked for a transition Platform refuses. The refusal is the consensus error
/// the SDK's structure check gives, and nothing was sent.
#[tokio::test]
async fn should_refuse_a_p2pkh_recipient_before_building_an_asset_lock() {
    let sdk = SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(PlatformVersion::latest())
        .build()
        .expect("mock sdk");
    let (error, address, seen, tracked) = fund_own_p2pkh_address_on(sdk).await;

    assert_refused_as_deprecated_before_any_lock(&error, &address, &seen, tracked);
}

/// A cold SDK, unpinned and still at its starting protocol version (14), admits a P2PKH
/// recipient by its own version. A verified answer showing the network at protocol version
/// 16 refuses it all the same, before any lock is built: the payment would be refused
/// after the Core funds were locked.
#[tokio::test]
async fn should_refuse_a_p2pkh_recipient_before_building_an_asset_lock_on_a_network_proven_at_protocol_version_16(
) {
    let (error, address, seen, tracked) =
        fund_own_p2pkh_address_on(cold_mock_sdk_on_network_at(16)).await;

    assert_refused_as_deprecated_before_any_lock(&error, &address, &seen, tracked);
}

/// On a network a verified answer shows at protocol version 15 the same request from a
/// cold SDK is admitted as before: the lock is built, and the call fails only when the
/// never-started SPV client refuses to send it.
#[tokio::test]
async fn should_build_the_asset_lock_for_a_p2pkh_recipient_on_a_network_proven_at_protocol_version_15(
) {
    let (error, _address, seen, tracked) =
        fund_own_p2pkh_address_on(cold_mock_sdk_on_network_at(15)).await;

    assert_eq!(seen.len(), 1, "one lock is built: {error:?}");
    assert!(!tracked, "a lock that was never sent is untracked again");
    assert!(
        !matches!(
            error.dispatched_source(),
            PlatformWalletError::Sdk(source) if source.consensus_error().is_some()
        ),
        "the request is not refused by a consensus rule: {error:?}"
    );
}

/// From protocol version 16 the wallet's own P2PQKH address is a recipient Platform
/// credits: on an SDK pinned at the latest version, facing a network a verified answer
/// shows at 16, the request passes the recipient rule and the version rule, the lock is
/// built, and the call fails only when the never-started SPV client refuses to send it.
#[tokio::test]
async fn should_build_the_asset_lock_for_an_own_p2pqkh_recipient_at_the_latest_version() {
    let (error, _address, seen, tracked) =
        fund_own_p2pqkh_address_on(pinned_mock_sdk_on_network_at(16)).await;

    assert_built_and_not_refused_by_a_rule(&error, &seen, tracked);
}

/// The same pinned SDK admits a P2PQKH recipient by its own version. A verified answer
/// showing the network still at 15 refuses it before any lock is built: a node there
/// cannot decode the transition.
#[tokio::test]
async fn should_refuse_a_p2pqkh_recipient_from_a_pinned_sdk_on_a_network_proven_at_protocol_version_15(
) {
    let (error, _address, seen, tracked) =
        fund_own_p2pqkh_address_on(pinned_mock_sdk_on_network_at(15)).await;

    assert!(seen.is_empty(), "no lock may be built: {seen:?}");
    assert!(!tracked, "no lock may be tracked");
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}

/// A cold SDK, still at its starting protocol version (14), does not have the P2PQKH type
/// yet. A verified answer showing the network at protocol version 16 admits it all the
/// same, and the lock is built.
#[tokio::test]
async fn should_build_the_asset_lock_for_an_own_p2pqkh_recipient_on_a_network_proven_at_protocol_version_16(
) {
    let (error, _address, seen, tracked) =
        fund_own_p2pqkh_address_on(cold_mock_sdk_on_network_at(16)).await;

    assert_built_and_not_refused_by_a_rule(&error, &seen, tracked);
}

/// On a network a verified answer shows at protocol version 15, a P2PQKH address is of a
/// type the network does not have: a node could not decode the transition. The request is
/// refused before any lock is built, with the error Platform gives for a transition that
/// is not active yet, and nothing was sent.
#[tokio::test]
async fn should_refuse_a_p2pqkh_recipient_before_building_an_asset_lock_on_a_network_proven_at_protocol_version_15(
) {
    let (error, _address, seen, tracked) =
        fund_own_p2pqkh_address_on(cold_mock_sdk_on_network_at(15)).await;

    assert!(seen.is_empty(), "no lock may be built: {seen:?}");
    assert!(!tracked, "no lock may be tracked");
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    let PlatformWalletError::Sdk(source) = error.dispatched_source() else {
        panic!("expected the SDK's consensus refusal, got {error:?}");
    };
    assert!(
        matches!(
            source.consensus_error(),
            Some(ConsensusError::BasicError(
                BasicError::StateTransitionNotActiveError(_)
            ))
        ),
        "{error:?}"
    );
}

/// A host whose persistence does not store `P2pqkh` addresses would take the funding's
/// changeset and keep nothing of the credited address, then reopen with a consumed lock and
/// no record of what it paid. A wallet on such a backend holds no `P2pqkh` address, so an
/// address of that type cannot be its remainder: the request is refused before any lock is
/// built, also on a network that would credit it.
#[tokio::test]
async fn should_refuse_a_p2pqkh_remainder_on_a_backend_that_does_not_store_such_addresses() {
    // The address the same seed derives, taken from a wallet on a backend that stores it.
    let derived = {
        let (manager, wallet_id) =
            test_platform_wallet_manager_with(Arc::new(P2pqkhStoringTestPersister)).await;
        manager
            .get_wallet(&wallet_id)
            .await
            .expect("wallet handle")
            .platform()
            .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
            .await
            .expect("an address derived at registration")
    };

    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet handle");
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
                ),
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
        .expect_err("the wallet does not hold the address");

    assert!(
        matches!(&error, PlatformWalletError::AddressNotFound(message)
            if message.contains("Remainder (change) address P2PQKH(")),
        "{error:?}"
    );
    assert!(
        seen.into_inner().unwrap().is_empty(),
        "no lock may be built"
    );
    let wm = wallet.wallet_manager().read().await;
    assert!(wm
        .get_wallet_info(&wallet_id)
        .expect("wallet registered")
        .tracked_asset_locks
        .is_empty());
}

/// One lock was built, was never sent and is untracked again, and no consensus rule
/// refused the request.
fn assert_built_and_not_refused_by_a_rule(
    error: &PlatformWalletError,
    seen: &[OutPoint],
    tracked: bool,
) {
    assert_eq!(seen.len(), 1, "one lock is built: {error:?}");
    assert!(!tracked, "a lock that was never sent is untracked again");
    assert!(
        !matches!(
            error.dispatched_source(),
            PlatformWalletError::Sdk(source) if source.consensus_error().is_some()
        ),
        "the request is not refused by a consensus rule: {error:?}"
    );
}

/// A cold SDK whose query for the network's protocol version fails (here its only node
/// refuses the connection) has no evidence the network still credits a P2PKH address, so
/// the request is refused before any lock is built, and nothing was sent. The caller gets
/// the SDK's own error, typed.
#[tokio::test]
async fn should_refuse_a_p2pkh_recipient_before_building_an_asset_lock_when_the_network_version_cannot_be_verified(
) {
    let (sdk, _port) = cold_sdk_refusing_connections();
    let (error, _address, seen, tracked) = fund_own_p2pkh_address_on(sdk).await;

    assert!(seen.is_empty(), "no lock may be built: {seen:?}");
    assert!(!tracked, "no lock may be tracked");
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::Sdk(
                dash_sdk::Error::DapiClientError(_)
                    | dash_sdk::Error::NoAvailableAddressesToRetry(_)
            )
        ),
        "the probe's transport failure: {error:?}"
    );
}

/// `error` is the consensus refusal of `address` the SDK's structure check gives, and it
/// came before any lock was built, tracked or sent.
fn assert_refused_as_deprecated_before_any_lock(
    error: &PlatformWalletError,
    address: &PlatformAddress,
    seen: &[OutPoint],
    tracked: bool,
) {
    assert!(seen.is_empty(), "no lock may be built: {seen:?}");
    assert!(!tracked, "no lock may be tracked");
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    let PlatformWalletError::Sdk(source) = error.dispatched_source() else {
        panic!("expected the SDK's consensus refusal, got {error:?}");
    };
    assert!(
        matches!(
            source.consensus_error(),
            Some(ConsensusError::BasicError(
                BasicError::DeprecatedPlatformAddressTypeError(refused)
            )) if refused.address() == address
        ),
        "{error:?}"
    );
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

/// Tracks a lock of `funding_type` at `status` (holding a ChainLock proof unless it is
/// still `Built`) in a fresh wallet whose platform-address wallet runs on `sdk`.
async fn tracked_lock_fixture_on(
    sdk: dash_sdk::Sdk,
    funding_type: AssetLockFundingType,
    status: AssetLockStatus,
) -> TrackedLockFixture {
    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet handle");
    let address = wallet
        .platform()
        .next_unused_receive_address(PlatformPaymentAccountKey {
            account: ChildIndex::ZERO,
            key_class: ChildIndex::ZERO,
        })
        .await
        .expect("owned platform payment address");
    let transaction = Transaction {
        version: 3,
        lock_time: 0,
        input: vec![],
        output: vec![],
        special_transaction_payload: None,
    };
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
        .get_wallet_info_mut(&wallet_id)
        .expect("wallet registered")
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
                // Recorded for a shielded funding this wallet built itself.
                shielded_recipient: (funding_type
                    == AssetLockFundingType::AssetLockShieldedAddressTopUp)
                    .then_some([9; SHIELDED_RECIPIENT_SIZE]),
                identity_recipient: None,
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

/// [`tracked_lock_fixture_on`] an SDK and a network that both still credit a P2PKH
/// address, so the recipient check passes and the lock's role decides.
async fn tracked_lock_fixture(
    funding_type: AssetLockFundingType,
    status: AssetLockStatus,
) -> TrackedLockFixture {
    tracked_lock_fixture_on(cold_mock_sdk_on_network_at(15), funding_type, status).await
}

impl TrackedLockFixture {
    // Both calls are boxed: the funding future is large, and a test holding several
    // would overflow a default test thread's stack.
    async fn generic_resume(&self) -> Result<PlatformAddressChangeSet, PlatformWalletError> {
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

    async fn shielded_remainder(&self) -> Result<PlatformAddressChangeSet, PlatformWalletError> {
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

/// Whether the call passed authorization and reached the resume: the
/// fixture's lock transaction has no payload, so the resume's credit
/// output derivation (`rederive_credit_output_path`) refuses it as an
/// `AssetLockTransaction`. A resumed lock's failure is never `NotSent`.
fn reached_resume(result: Result<PlatformAddressChangeSet, PlatformWalletError>) -> bool {
    let Err(error) = result else {
        return false;
    };
    assert_ne!(
        error.payment_delivery(),
        PaymentDelivery::NotSent,
        "{error:?}"
    );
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
    assert!(
        reached_resume(result),
        "the shielded-remainder entry point must pass authorization and reach resume"
    );
    assert_eq!(
        fixture.tracked_status().await,
        Some(AssetLockStatus::ChainLocked),
        "a failed resume leaves the lock tracked as it was"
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
            assert!(
                matches!(
                    result,
                    Err(PlatformWalletError::AssetLockFundingMismatch {
                        actual_funding_type,
                        ..
                    }) if actual_funding_type == funding_type
                ),
                "{funding_type:?} lock must be refused for address funding, got {result:?}"
            );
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

/// A wallet drain's lock is a shielded lock with an operation id. The address-funding
/// path cannot settle it, so the shielded-remainder entry point refuses it at the
/// resume's entry, as a lock of another role, and leaves it as it was.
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
            .expect("wallet registered")
            .tracked_asset_locks
            .get_mut(&fixture.out_point)
            .expect("the tracked lock")
            .operation_id = Some([7; 16]);

        let error = fixture
            .shielded_remainder()
            .await
            .expect_err("a pending wallet drain's lock is not admitted");

        assert!(
            matches!(
                error,
                PlatformWalletError::AssetLockFundingMismatch {
                    expected_funding_type: AssetLockFundingType::AssetLockAddressTopUp,
                    actual_funding_type: AssetLockFundingType::AssetLockShieldedAddressTopUp,
                    ..
                }
            ),
            "{error:?}"
        );
        assert_eq!(fixture.tracked_status().await, Some(status));
    }
}

/// A wallet restored from the same seed reconstructs another wallet's pending drain lock
/// from the chain with no operation id, and no recorded recipient either. Spending it
/// into addresses would let the wallet that built it record a shield that never
/// happened, so a shielded lock with no recorded recipient is refused like a lock of
/// another role.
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
            .expect("wallet registered")
            .tracked_asset_locks
            .get_mut(&fixture.out_point)
            .expect("the tracked lock")
            .shielded_recipient = None;

        let error = fixture
            .shielded_remainder()
            .await
            .expect_err("a lock with no recorded recipient is not admitted");

        assert!(
            matches!(
                error,
                PlatformWalletError::AssetLockFundingMismatch {
                    expected_funding_type: AssetLockFundingType::AssetLockAddressTopUp,
                    actual_funding_type: AssetLockFundingType::AssetLockShieldedAddressTopUp,
                    ..
                }
            ),
            "{error:?}"
        );
        assert_eq!(fixture.tracked_status().await, Some(status));
    }
}

/// The Core funds of a resumed lock are already locked, so a recipient the wallet
/// refuses (here the remainder is no address of the account) must not read as a payment
/// that never left: the refusal keeps its diagnostic and is not `NotSent`, on the
/// shielded-remainder entry point and on the generic resume alike.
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
        let error = result.expect_err("a remainder the account does not own is refused");
        assert_ne!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{error:?}"
        );
        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::AddressNotFound(_)
            ),
            "{error:?}"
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
        .expect("wallet registered")
        .tracked_asset_locks
        .remove(&fixture.out_point);
    assert!(matches!(
        fixture.shielded_remainder().await,
        Err(PlatformWalletError::AssetLockNotTracked(out_point))
            if out_point == fixture.out_point
    ));
}

/// The remainder of a shielded lock goes to platform addresses, so the recipients are
/// held to what Platform may credit before the lock is resumed. An SDK at the latest
/// protocol version refuses a P2PKH recipient with Platform's consensus error; an earlier
/// attempt may have sent the resumed lock, so the refusal is not `NotSent`, and the lock
/// stays tracked as it was.
#[tokio::test]
async fn should_refuse_a_p2pkh_recipient_before_resuming_a_shielded_lock_without_claiming_nothing_was_sent(
) {
    let sdk = SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(PlatformVersion::latest())
        .build()
        .expect("mock sdk");
    let fixture = tracked_lock_fixture_on(
        sdk,
        AssetLockFundingType::AssetLockShieldedAddressTopUp,
        AssetLockStatus::ChainLocked,
    )
    .await;

    let error = fixture
        .shielded_remainder()
        .await
        .expect_err("a P2PKH recipient is refused at the latest protocol version");

    assert_refused_as_deprecated_on_a_resume(&error, &fixture).await;
    assert_eq!(
        fixture.tracked_status().await,
        Some(AssetLockStatus::ChainLocked)
    );
}

/// A shielded lock still `Built` is one the resume would broadcast. On a network a
/// verified answer shows at protocol version 16 its P2PKH recipient is refused before that
/// broadcast, whatever the SDK's own version, and the lock stays `Built`.
#[tokio::test]
async fn should_not_broadcast_a_built_shielded_lock_for_a_recipient_the_network_refuses() {
    let fixture = tracked_lock_fixture_on(
        cold_mock_sdk_on_network_at(16),
        AssetLockFundingType::AssetLockShieldedAddressTopUp,
        AssetLockStatus::Built,
    )
    .await;

    let error = fixture
        .shielded_remainder()
        .await
        .expect_err("the network refuses a P2PKH recipient at protocol version 16");

    assert_refused_as_deprecated_on_a_resume(&error, &fixture).await;
    assert_eq!(fixture.tracked_status().await, Some(AssetLockStatus::Built));
}

/// `error` is the consensus refusal of the fixture's recipient, classed as a resume's
/// refusal is: never `NotSent`.
async fn assert_refused_as_deprecated_on_a_resume(
    error: &PlatformWalletError,
    fixture: &TrackedLockFixture,
) {
    assert_ne!(
        error.payment_delivery(),
        PaymentDelivery::NotSent,
        "{error:?}"
    );
    let PlatformWalletError::Sdk(source) = error.dispatched_source() else {
        panic!("expected the SDK's consensus refusal, got {error:?}");
    };
    assert!(
        matches!(
            source.consensus_error(),
            Some(ConsensusError::BasicError(
                BasicError::DeprecatedPlatformAddressTypeError(refused)
            )) if fixture.addresses.contains_key(refused.address())
        ),
        "{error:?}"
    );
}

#[test]
fn rejects_empty_address_infos_for_non_empty_recipients() {
    let mut addresses = BTreeMap::new();
    addresses.insert(p2pkh(1), None);
    let address_infos: AddressInfos = AddressInfos::new();
    let err = validate_address_infos_complete(&addresses, &address_infos)
        .expect_err("empty address_infos must be rejected");
    let msg = format!("{}", err);
    assert!(
        msg.contains("returned no address infos"),
        "unexpected error: {msg}"
    );
}

#[test]
fn rejects_recipient_with_none_address_info() {
    // The proof contract violation we actually hit in practice:
    // proof carries the recipient key but with a `None` value.
    // Pre-fix, this slipped past the inline `is_empty()` guard
    // and the asset lock got consumed regardless.
    let mut addresses = BTreeMap::new();
    addresses.insert(p2pkh(1), None);
    let mut address_infos: AddressInfos = AddressInfos::new();
    address_infos.insert(p2pkh(1), None);
    let err = validate_address_infos_complete(&addresses, &address_infos)
        .expect_err("None info must be rejected");
    let msg = format!("{}", err);
    assert!(
        msg.contains("omitted usable AddressInfo"),
        "unexpected: {msg}"
    );
}

#[test]
fn rejects_recipient_absent_from_address_infos() {
    // Multi-recipient case: proof present for one address but
    // missing the other entirely. Without the per-recipient
    // check, this would also silently consume the lock with
    // partial crediting.
    let mut addresses = BTreeMap::new();
    addresses.insert(p2pkh(1), Some(500));
    addresses.insert(p2pkh(2), None);
    let mut address_infos: AddressInfos = AddressInfos::new();
    address_infos.insert(p2pkh(1), Some(info(p2pkh(1))));
    let err = validate_address_infos_complete(&addresses, &address_infos)
        .expect_err("missing recipient must be rejected");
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
    validate_address_infos_complete(&addresses, &address_infos).expect("complete proof must pass");
}
