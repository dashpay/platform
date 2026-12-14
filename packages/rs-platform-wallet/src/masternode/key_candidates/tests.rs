use super::super::list::test_support::masternode;
use super::super::locator::bls_public_keys;
use super::*;
use crate::test_support::sync_test_platform_wallet;
use crate::wallet::platform_wallet::PlatformWallet;
use std::sync::Arc;

/// Derivation and the wallet-manager reads are blocking, so the async
/// setup runs on its own runtime and the candidates query runs outside
/// it — the same threading shape the FFI worker gives it.
fn test_wallet() -> Arc<PlatformWallet> {
    sync_test_platform_wallet()
}

/// The registrar update refuses an index past the tracked window, so
/// the picker must not offer one.
#[test]
fn should_list_only_indices_a_registrar_update_accepts() {
    let wallet = test_wallet();
    let summaries = vec![masternode(0x44)];

    for (kind, window) in [
        (
            ProviderKeyKind::Operator,
            wallet
                .provider_operator_tracked_window()
                .expect("operator window"),
        ),
        (
            ProviderKeyKind::Voting,
            wallet
                .provider_voting_tracked_window()
                .expect("voting window"),
        ),
    ] {
        let candidates =
            provider_key_candidates(&wallet, &summaries, kind, MAX_PROVIDER_KEY_CANDIDATES)
                .expect("candidates");
        let indices: Vec<u32> = candidates.iter().map(|c| c.index).collect();
        assert_eq!(indices, (0..window).collect::<Vec<_>>(), "{kind:?}");
    }
}

#[test]
fn candidates_join_operator_keys_under_both_serializations() {
    let wallet = test_wallet();

    let derived0 = wallet
        .derive_provider_key_at_index(ProviderKeyKind::Operator, 0, None, false)
        .expect("operator key 0");
    let modern0: [u8; 48] = derived0.public_key_bytes.as_slice().try_into().expect("48");
    let legacy1: [u8; 48] = wallet
        .derive_provider_key_at_index(ProviderKeyKind::Operator, 1, None, false)
        .expect("operator key 1")
        .legacy_public_key_bytes
        .expect("operator keys carry a legacy form")
        .as_slice()
        .try_into()
        .expect("48");

    let mut used_modern = masternode(0x11);
    used_modern.operator_public_key = modern0;
    let mut used_legacy = masternode(0x22);
    used_legacy.operator_public_key = legacy1;
    let summaries = vec![used_modern, used_legacy];

    let candidates = provider_key_candidates(&wallet, &summaries, ProviderKeyKind::Operator, 3)
        .expect("candidates");
    assert_eq!(candidates.len(), 3);
    assert_eq!(
        candidates[0].used_by,
        Some([0x11; 32]),
        "modern-serialization usage is joined"
    );
    assert_eq!(
        candidates[1].used_by,
        Some([0x22; 32]),
        "legacy-serialization usage is joined"
    );
    assert_eq!(candidates[2].used_by, None, "an unused key stays eligible");
    assert!(
        candidates[0].address.is_none(),
        "BLS keys have no address form"
    );
    assert_eq!(candidates[0].public_key_bytes.len(), 48);
}

#[test]
fn candidates_join_voting_keys_by_key_id() {
    let wallet = test_wallet();

    let derived = wallet
        .derive_provider_key_at_index(ProviderKeyKind::Voting, 0, None, false)
        .expect("voting key 0");
    let key_id = hash160::Hash::hash(&derived.public_key_bytes).to_byte_array();

    let mut used = masternode(0x33);
    used.voting_key_id = key_id;
    let summaries = vec![used];

    let candidates = provider_key_candidates(&wallet, &summaries, ProviderKeyKind::Voting, 2)
        .expect("candidates");
    assert_eq!(candidates[0].used_by, Some([0x33; 32]));
    assert_eq!(candidates[1].used_by, None);
    assert!(
        candidates[0].address.is_some(),
        "voting keys carry their P2PKH address for display"
    );
    assert_eq!(candidates[0].public_key_bytes.len(), 33);
}

/// Regression for the review's wallet-removal race: the candidates
/// extern resolves the `PlatformWallet` handle, awaits the masternode
/// list, and only then derives — a window in which the host can
/// delete the wallet. Derivation must surface that as an error
/// through the fallible wallet lookup, not abort on the guard's
/// `expect("wallet exists in guard")` at the non-unwinding C
/// boundary.
#[test]
fn removed_wallet_is_an_error_not_a_panic() {
    let wallet = test_wallet();
    let summaries = vec![masternode(0x55)];

    wallet
        .wallet_manager()
        .blocking_write()
        .remove_wallet(&wallet.wallet_id())
        .expect("the test wallet is registered");

    let err = provider_key_candidates(&wallet, &summaries, ProviderKeyKind::Operator, 3)
        .expect_err("a removed wallet must come back as an error");
    assert!(matches!(err, PlatformWalletError::WalletNotFound(_)));
}

#[test]
fn unsupported_kinds_zero_counts_and_oversized_counts_are_handled() {
    let wallet = test_wallet();
    let summaries = vec![masternode(0x44)];

    for kind in [ProviderKeyKind::Owner, ProviderKeyKind::PlatformNode] {
        let err = provider_key_candidates(&wallet, &summaries, kind, 1)
            .expect_err("owner / platform-node kinds are refused");
        assert!(matches!(err, PlatformWalletError::InvalidParameter(_)));
    }

    let empty = provider_key_candidates(&wallet, &summaries, ProviderKeyKind::Operator, 0)
        .expect("zero count is an empty listing");
    assert!(empty.is_empty());

    let err = provider_key_candidates(
        &wallet,
        &summaries,
        ProviderKeyKind::Operator,
        MAX_PROVIDER_KEY_CANDIDATES + 1,
    )
    .expect_err("counts above the bound are refused before any allocation");
    assert!(matches!(err, PlatformWalletError::InvalidParameter(_)));

    // Sanity: a valid operator secret's own serializations round
    // through the same join the picker uses.
    let (basic, legacy) = bls_public_keys(&[7u8; 32]).expect("valid scalar");
    assert_ne!(basic, legacy, "the two serializations differ in flag bits");
}
