use super::*;
use crate::test_support::{fund_test_platform_wallet, test_platform_wallet_manager};
use dash_sdk::query_types::AddressInfo;
use dashcore::OutPoint;
use dpp::version::LATEST_PLATFORM_VERSION;
use key_wallet::account::account_collection::PlatformPaymentAccountKey;
use std::sync::Mutex;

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
fn owned(tags: &[u8]) -> impl Fn(&PlatformP2PKHAddress) -> bool + '_ {
    move |addr: &PlatformP2PKHAddress| {
        tags.iter()
            .any(|t| PlatformP2PKHAddress::new([*t; 20]) == *addr)
    }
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
            format!("{err}").contains("Only P2PKH addresses are supported"),
            "{ownership:?}: unexpected error: {err}"
        );
    }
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
    };

    let funding =
        enforce_asset_lock_amount_covers_address_funding_floor(funding, 2, LATEST_PLATFORM_VERSION)
            .expect("DPP rejects only amounts below the admission floor");

    assert!(matches!(
        funding,
        AssetLockFunding::FromWalletBalance {
            amount_duffs,
            account_index: 0
        } if amount_duffs == required
    ));
}

#[test]
fn address_funding_floor_is_installed_for_fresh_drain_builds() {
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingAccount;

    let required = minimum_address_funding_asset_lock_duffs(2, LATEST_PLATFORM_VERSION);
    let funding = AssetLockFunding::DrainAccountBalance {
        account: AssetLockFundingAccount::Bip44 { account_index: 0 },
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
        account: AssetLockFundingAccount::Bip44 { account_index: 0 },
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
    let address = wallet
        .platform()
        .next_unused_receive_address(
            key_wallet::account::account_collection::PlatformPaymentAccountKey {
                account: 0,
                key_class: 0,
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
    let signer = fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 10_000_000).await;
    let address = wallet
        .platform()
        .next_unused_receive_address(PlatformPaymentAccountKey {
            account: 0,
            key_class: 0,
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
    let signer = fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 10_000_000).await;
    let address = wallet
        .platform()
        .next_unused_receive_address(PlatformPaymentAccountKey {
            account: 0,
            key_class: 0,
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
