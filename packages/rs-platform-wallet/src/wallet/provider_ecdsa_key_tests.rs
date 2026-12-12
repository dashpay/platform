//! End-to-end coverage for the secp256k1 arm of
//! [`PlatformWallet::derive_provider_key_at_index`].
//!
//! The sibling unit tests in `provider_key_at_index.rs` pin the derivation
//! *paths* by re-deriving them from a bare key-wallet — useful, but they never
//! call the entry point the FFI calls, so `include_private`, the address / WIF
//! outputs, and the seed-vs-xpub cross-check went uncovered. That gap has
//! already cost once: the first cut of this arm used a wrapper that refuses
//! watch-only accounts, and every path test passed while the iOS app failed on
//! device, because those tests build seed-bearing wallets and never reach the
//! gate.
//!
//! These drive the real method.
//!
//! `derive_provider_key_at_index` is synchronous and takes the wallet-manager
//! lock with `blocking_read`, so it panics if called on an async executor
//! thread. The tests therefore run on a multi-thread runtime and call it
//! through `block_in_place` — which is also how a caller must treat it.

use tokio::task::block_in_place;

use dashcore::Network;
use key_wallet::account::StandardAccountType;

use crate::test_support::{funded_wallet_manager, platform_wallet_in};
use crate::wallet::platform_wallet::PlatformWallet;
use crate::wallet::provider_key_at_index::ProviderKeyKind;

/// A `PlatformWallet` over a fresh, seed-bearing test wallet.
async fn platform_wallet() -> PlatformWallet {
    let (wallet_manager, wallet_id, _, _) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    platform_wallet_in(wallet_manager, wallet_id).await
}

/// The network the test wallet was created on, so address expectations are not
/// hardcoded to one chain.
async fn wallet_network(wallet: &PlatformWallet) -> Network {
    let manager = wallet.wallet_manager().read().await;
    manager.get_wallet(&wallet.wallet_id()).unwrap().network
}

#[tokio::test(flavor = "multi_thread")]
async fn public_listing_has_address_and_no_private_material() {
    let wallet = platform_wallet().await;

    for kind in [ProviderKeyKind::Owner, ProviderKeyKind::Voting] {
        let derived =
            block_in_place(|| wallet.derive_provider_key_at_index(kind, 0, None, false)).unwrap();

        assert!(
            derived.private_key.is_none(),
            "{kind:?}: no private scalar was requested"
        );
        assert!(
            derived.private_key_wif.is_none(),
            "{kind:?}: no WIF without a private reveal"
        );
        assert!(
            derived.address.is_some(),
            "{kind:?}: secp256k1 keys have an on-chain address"
        );
        assert!(
            derived.legacy_public_key_bytes.is_none() && derived.node_id.is_none(),
            "{kind:?}: BLS legacy form and platform node id belong to other curves"
        );
        assert_eq!(derived.index, 0);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn private_reveal_is_internally_consistent() {
    use dashcore::PrivateKey;

    let wallet = platform_wallet().await;
    let network = wallet_network(&wallet).await;

    for kind in [ProviderKeyKind::Owner, ProviderKeyKind::Voting] {
        for index in [0u32, 1, 19] {
            let derived =
                block_in_place(|| wallet.derive_provider_key_at_index(kind, index, None, true))
                    .unwrap();

            let scalar = derived.private_key.as_ref().unwrap();
            let wif = derived.private_key_wif.as_ref().unwrap();
            let address = derived.address.as_ref().unwrap();

            // WIF and raw scalar must be the same key.
            let from_wif = PrivateKey::from_wif(wif).unwrap();
            assert_eq!(
                from_wif.inner.to_bytes().to_vec(),
                **scalar,
                "{kind:?}#{index}: WIF and raw scalar disagree"
            );

            // The reported public key must be this private key's.
            assert_eq!(
                from_wif.public_key().to_bytes(),
                derived.public_key_bytes,
                "{kind:?}#{index}: public key does not belong to the returned private key"
            );

            // ...and the reported address must be that public key's P2PKH on
            // this wallet's own network, not a hardcoded chain.
            let expected = dashcore::Address::p2pkh(&from_wif.public_key(), network);
            assert_eq!(
                address,
                &expected.to_string(),
                "{kind:?}#{index}: address is not the returned key's P2PKH"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn indexes_produce_distinct_keys() {
    let wallet = platform_wallet().await;

    let keys: Vec<Vec<u8>> = (0u32..5)
        .map(|index| {
            block_in_place(|| {
                wallet.derive_provider_key_at_index(ProviderKeyKind::Voting, index, None, false)
            })
            .unwrap()
            .public_key_bytes
        })
        .collect();

    let mut unique = keys.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), keys.len());
}

/// Owner and voting keys live on different DIP-3 branches, so the same index
#[tokio::test(flavor = "multi_thread")]
async fn owner_and_voting_do_not_share_keys() {
    let wallet = platform_wallet().await;

    let owner = block_in_place(|| {
        wallet.derive_provider_key_at_index(ProviderKeyKind::Owner, 0, None, false)
    })
    .unwrap();
    let voting = block_in_place(|| {
        wallet.derive_provider_key_at_index(ProviderKeyKind::Voting, 0, None, false)
    })
    .unwrap();

    assert_ne!(owner.public_key_bytes, voting.public_key_bytes);
}

#[tokio::test(flavor = "multi_thread")]
async fn foreign_seed_is_rejected_by_the_cross_check() {
    let wallet = platform_wallet().await;

    // A valid seed, just not this wallet's.
    let foreign_seed = [7u8; 64];
    let result = block_in_place(|| {
        wallet.derive_provider_key_at_index(ProviderKeyKind::Voting, 0, Some(&foreign_seed), true)
    });

    // `expect_err` would require `Debug` on `ProviderDerivedKey`, which holds
    // private key material — deriving it to satisfy a test would be a leak
    // waiting to happen in a log line.
    match result {
        Ok(_) => panic!("a foreign seed must not produce a key"),
        Err(err) => assert!(
            format!("{err:?}").contains("inconsistent"),
            "expected the cross-check to reject it, got: {err:?}"
        ),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn explicitly_supplied_seed_matches_the_resident_one() {
    let wallet = platform_wallet().await;

    let resident = block_in_place(|| {
        wallet.derive_provider_key_at_index(ProviderKeyKind::Voting, 3, None, true)
    })
    .unwrap();

    let seed = {
        let manager = wallet.wallet_manager().read().await;
        manager
            .get_wallet(&wallet.wallet_id())
            .unwrap()
            .wallet_seed_bytes()
            .unwrap()
    };

    let supplied = block_in_place(|| {
        wallet.derive_provider_key_at_index(ProviderKeyKind::Voting, 3, Some(&*seed), true)
    })
    .unwrap();

    assert_eq!(resident.public_key_bytes, supplied.public_key_bytes);
    assert_eq!(resident.address, supplied.address);
    assert_eq!(
        resident.private_key.as_deref(),
        supplied.private_key.as_deref()
    );
}
