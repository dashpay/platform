use super::SeedBindingVerification;
use crate::test_support::{empty_manager as make_manager, NoopTestPersister as NoopPersister};
use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use key_wallet::bip32::ChildIndex;
use key_wallet::mnemonic::Mnemonic;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Network;
use zeroize::Zeroizing;

use crate::error::PlatformWalletError;

use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
use crate::wallet::platform_wallet::WalletId;
use crate::PlatformWalletManager;

const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
     abandon abandon abandon abandon abandon about";

fn seed_for(phrase: &str) -> Zeroizing<[u8; 64]> {
    Mnemonic::from_phrase(phrase).unwrap().to_seed("")
}

#[tokio::test]
async fn verify_seed_binds_accepts_matching_signer() {
    let manager = make_manager();
    let network = Network::Testnet;
    let seed = seed_for(TEST_MNEMONIC);

    let wallet = manager.seeded_wallet(network, &seed).await;
    assert!(!wallet.state().await.wallet().has_seed());

    let crypto = SeedCryptoProvider::from_seed(*seed, network);
    wallet.verify_seed_binds(&crypto).await.unwrap();
}

#[tokio::test]
async fn verify_seed_binds_rejects_wrong_signer() {
    let manager = make_manager();
    let network = Network::Testnet;
    let seed = seed_for(TEST_MNEMONIC);

    let wallet = manager.seeded_wallet(network, &seed).await;

    let wrong_seed =
        seed_for("legal winner thank year wave sausage worth useful legal winner thank yellow");
    let wrong_crypto = SeedCryptoProvider::from_seed(*wrong_seed, network);

    let err = wallet
        .verify_seed_binds(&wrong_crypto)
        .await
        .expect_err("a signer for a different seed must be rejected");
    std::assert_matches!(
        err,
        PlatformWalletError::SeedMismatch { .. },
        "expected SeedMismatch, got: {err:?}"
    );
}

#[tokio::test]
async fn verify_with_no_marker_runs_full_check_and_returns_marker() {
    let manager = make_manager();
    let network = Network::Testnet;
    let seed = seed_for(TEST_MNEMONIC);

    let wallet = manager.seeded_wallet(network, &seed).await;

    let crypto = SeedCryptoProvider::from_seed(*seed, network);
    let (outcome, marker) = wallet
        .verify_seed_binds_with_marker(&crypto, None, Some("stamp-1"))
        .await
        .unwrap();
    assert_eq!(outcome, SeedBindingVerification::Verified);

    let expected_xpub = wallet
        .state()
        .await
        .wallet()
        .get_bip44_account(ChildIndex::ZERO)
        .unwrap()
        .account_xpub
        .to_string();
    assert_eq!(
        marker.as_deref(),
        Some(format!("{expected_xpub}|stamp-1").as_str())
    );
}

#[tokio::test]
async fn verify_with_matching_marker_skips_signer() {
    let manager = make_manager();
    let network = Network::Testnet;
    let seed = seed_for(TEST_MNEMONIC);

    let wallet = manager.seeded_wallet(network, &seed).await;
    let xpub = wallet
        .state()
        .await
        .wallet()
        .get_bip44_account(ChildIndex::ZERO)
        .unwrap()
        .account_xpub
        .to_string();
    let marker = format!("{xpub}|stamp-1");

    let wrong_seed =
        seed_for("legal winner thank year wave sausage worth useful legal winner thank yellow");
    let wrong_crypto = SeedCryptoProvider::from_seed(*wrong_seed, network);

    let (outcome, returned) = wallet
        .verify_seed_binds_with_marker(&wrong_crypto, Some(&marker), Some("stamp-1"))
        .await
        .expect("a matching marker must short-circuit before the signer runs");
    assert_eq!(outcome, SeedBindingVerification::MarkerMatched);
    assert_eq!(returned, None);
}

#[tokio::test]
async fn verify_with_changed_keychain_stamp_reruns_full_check() {
    let manager = make_manager();
    let network = Network::Testnet;
    let seed = seed_for(TEST_MNEMONIC);

    let wallet = manager.seeded_wallet(network, &seed).await;
    let xpub = wallet
        .state()
        .await
        .wallet()
        .get_bip44_account(ChildIndex::ZERO)
        .unwrap()
        .account_xpub
        .to_string();
    let marker = format!("{xpub}|stamp-1");

    let wrong_seed =
        seed_for("legal winner thank year wave sausage worth useful legal winner thank yellow");
    let wrong_crypto = SeedCryptoProvider::from_seed(*wrong_seed, network);
    let err = wallet
        .verify_seed_binds_with_marker(&wrong_crypto, Some(&marker), Some("stamp-2"))
        .await
        .expect_err("a stamp change must force the full check, catching a replaced mnemonic");
    std::assert_matches!(
        err,
        PlatformWalletError::SeedMismatch { .. },
        "expected SeedMismatch, got: {err:?}"
    );

    let crypto = SeedCryptoProvider::from_seed(*seed, network);
    let (outcome, returned) = wallet
        .verify_seed_binds_with_marker(&crypto, Some(&marker), Some("stamp-2"))
        .await
        .expect("the wallet's own seed must re-verify after a stamp change");
    assert_eq!(outcome, SeedBindingVerification::Verified);
    assert_eq!(returned, Some(format!("{xpub}|stamp-2")));
}

#[tokio::test]
async fn verify_without_stamp_never_matches_and_returns_no_marker() {
    let manager = make_manager();
    let network = Network::Testnet;
    let seed = seed_for(TEST_MNEMONIC);

    let wallet = manager.seeded_wallet(network, &seed).await;
    let xpub = wallet
        .state()
        .await
        .wallet()
        .get_bip44_account(ChildIndex::ZERO)
        .unwrap()
        .account_xpub
        .to_string();

    let crypto = SeedCryptoProvider::from_seed(*seed, network);
    let (outcome, returned) = wallet
        .verify_seed_binds_with_marker(&crypto, Some(&format!("{xpub}|stamp-1")), None)
        .await
        .unwrap();
    assert_eq!(outcome, SeedBindingVerification::Verified);
    assert_eq!(returned, None);
}

#[tokio::test]
async fn verify_with_stale_marker_falls_through_to_full_check() {
    let manager = make_manager();
    let network = Network::Testnet;
    let seed = seed_for(TEST_MNEMONIC);

    let wallet = manager.seeded_wallet(network, &seed).await;
    let current_xpub = wallet
        .state()
        .await
        .wallet()
        .get_bip44_account(ChildIndex::ZERO)
        .unwrap()
        .account_xpub
        .to_string();

    let crypto = SeedCryptoProvider::from_seed(*seed, network);
    let (outcome, marker) = wallet
        .verify_seed_binds_with_marker(
            &crypto,
            Some("stale-marker-from-a-previous-import"),
            Some("stamp-1"),
        )
        .await
        .expect("the wallet's own seed must bind after a stale marker");
    assert_eq!(outcome, SeedBindingVerification::Verified);
    assert_eq!(marker, Some(format!("{current_xpub}|stamp-1")));

    let wrong_seed =
        seed_for("legal winner thank year wave sausage worth useful legal winner thank yellow");
    let wrong_crypto = SeedCryptoProvider::from_seed(*wrong_seed, network);
    let err = wallet
        .verify_seed_binds_with_marker(
            &wrong_crypto,
            Some("stale-marker-from-a-previous-import"),
            Some("stamp-1"),
        )
        .await
        .expect_err("a stale marker must not let a wrong signer through");
    std::assert_matches!(
        err,
        PlatformWalletError::SeedMismatch { .. },
        "expected SeedMismatch, got: {err:?}"
    );
}

#[tokio::test]
async fn verify_seed_binds_rejects_wallet_without_bip44_account() {
    let manager = make_manager();
    let network = Network::Testnet;
    let seed = seed_for(TEST_MNEMONIC);

    let wallet = manager
        .create_wallet_from_seed_bytes(network, &seed, WalletAccountCreationOptions::None, Some(0))
        .await
        .unwrap();
    assert!(wallet
        .state()
        .await
        .wallet()
        .get_bip44_account(ChildIndex::ZERO)
        .is_none());

    let crypto = SeedCryptoProvider::from_seed(*seed, network);
    let err = wallet
        .verify_seed_binds(&crypto)
        .await
        .expect_err("a wallet with no BIP44 account 0 cannot be bound");
    std::assert_matches!(
        err,
        PlatformWalletError::InvalidIdentityData(_),
        "expected InvalidIdentityData, got: {err:?}"
    );
}

// -----------------------------------------------------------------------
// The gate in front of the drain.
//
// `verify_seed_binds` above proves the check itself is right. These prove
// the drain cannot run without it — the property that matters for the FFI
// entry point every JNI client binds to, which must not reach the drains
// directly and skip the check.
// -----------------------------------------------------------------------

const FOREIGN_MNEMONIC: &str =
    "legal winner thank year wave sausage worth useful legal winner thank yellow";

/// Only ever passed as `None`, so the auto-accept pass is skipped — but the
/// generic still has to be named.
#[derive(Debug)]
struct UnusedSigner;

#[async_trait::async_trait]
impl dpp::identity::signer::Signer<dpp::identity::IdentityPublicKey> for UnusedSigner {
    async fn sign(
        &self,
        _key: &dpp::identity::IdentityPublicKey,
        _data: &[u8],
    ) -> Result<dpp::platform_value::BinaryData, dpp::ProtocolError> {
        unreachable!("the auto-accept pass is never reached with a None signer")
    }

    async fn sign_create_witness(
        &self,
        _key: &dpp::identity::IdentityPublicKey,
        _data: &[u8],
    ) -> Result<dpp::address_funds::AddressWitness, dpp::ProtocolError> {
        unreachable!("the auto-accept pass is never reached with a None signer")
    }

    fn can_sign_with(&self, _key: &dpp::identity::IdentityPublicKey) -> bool {
        false
    }
}

async fn wallet_with_queued_contact_crypto() -> (
    Arc<PlatformWalletManager<NoopPersister>>,
    Arc<crate::PlatformWallet>,
    WalletId,
) {
    wallet_with_queued_contact_crypto_from(TEST_MNEMONIC).await
}

async fn wallet_with_queued_contact_crypto_from(
    phrase: &str,
) -> (
    Arc<PlatformWalletManager<NoopPersister>>,
    Arc<crate::PlatformWallet>,
    WalletId,
) {
    use crate::changeset::{
        upsert_pending_contact_crypto, PendingContactCrypto, PendingContactCryptoOp,
    };
    use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
    use dpp::identity::v0::IdentityV0;
    use dpp::prelude::Identifier;

    let manager = make_manager();
    let wallet = manager
        .seeded_wallet(Network::Testnet, &seed_for(phrase))
        .await;
    let wallet_id = wallet.wallet_id();
    let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));

    let mut wm = manager.wallet_manager.write().await;
    let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
    info.identity_manager
        .add_identity(
            dpp::identity::Identity::V0(IdentityV0 {
                id: Identifier::from([1u8; 32]),
                public_keys: std::collections::BTreeMap::new(),
                balance: 0,
                revision: 0,
            }),
            0,
            wallet_id,
            &persister,
        )
        .unwrap();
    let managed = info
        .identity_manager
        .managed_identity_mut(&Identifier::from([1u8; 32]))
        .unwrap();
    upsert_pending_contact_crypto(
        managed.dashpay_pending_contact_crypto_mut(),
        PendingContactCrypto {
            owner_identity_id: Identifier::from([1u8; 32]),
            contact_id: Identifier::from([2u8; 32]),
            op: PendingContactCryptoOp::RegisterReceiving,
            enqueued_at_ms: 0,
        },
    );
    drop(wm);

    (manager, wallet, wallet_id)
}

async fn receiving_account_count(
    manager: &PlatformWalletManager<NoopPersister>,
    wallet_id: &WalletId,
) -> usize {
    let wm = manager.wallet_manager.read().await;
    wm.get_wallet_info(wallet_id)
        .map(|info| info.core_wallet.accounts.dashpay_receival_accounts.len())
        .unwrap_or(0)
}

async fn drainable(wallet: &crate::PlatformWallet) -> usize {
    wallet.test_dashpay().drainable_contact_crypto_count().await
}

#[tokio::test]
async fn a_wrong_seed_provider_is_refused_before_the_drain() {
    let (manager, wallet, wallet_id) = wallet_with_queued_contact_crypto().await;
    assert_eq!(receiving_account_count(&manager, &wallet_id).await, 0);
    assert_eq!(drainable(&wallet).await, 1);

    let foreign = SeedCryptoProvider::from_seed(*seed_for(FOREIGN_MNEMONIC), Network::Testnet);
    let err = wallet
        .drain_pending_contact_crypto_verified(&foreign, None::<&UnusedSigner>, None)
        .await
        .expect_err("a provider that does not own the wallet must be refused");

    std::assert_matches!(
        err,
        PlatformWalletError::SeedMismatch { .. },
        "the refusal must be the typed wrong-seed error, got: {err:?}"
    );
    assert_eq!(receiving_account_count(&manager, &wallet_id).await, 0);
    assert_eq!(drainable(&wallet).await, 1);
}

#[tokio::test]
async fn the_owning_seed_passes_the_gate_and_the_drain_runs() {
    let (manager, wallet, wallet_id) = wallet_with_queued_contact_crypto().await;

    let owning = SeedCryptoProvider::from_seed(*seed_for(TEST_MNEMONIC), Network::Testnet);
    let drained = wallet
        .drain_pending_contact_crypto_verified(&owning, None::<&UnusedSigner>, None)
        .await
        .unwrap();

    assert_eq!(drained, 1);
    assert_eq!(receiving_account_count(&manager, &wallet_id).await, 1);
}

#[tokio::test]
async fn an_empty_queue_never_consults_the_provider() {
    let manager = make_manager();
    let wallet = manager
        .seeded_wallet(Network::Testnet, &seed_for(TEST_MNEMONIC))
        .await;
    assert_eq!(drainable(&wallet).await, 0);

    let foreign = SeedCryptoProvider::from_seed(*seed_for(FOREIGN_MNEMONIC), Network::Testnet);
    let drained = wallet
        .drain_pending_contact_crypto_verified(&foreign, None::<&UnusedSigner>, None)
        .await
        .expect("with nothing to drain the binding check must not run at all");
    assert_eq!(drained, 0);
}

/// Funding signer for the send path. Must never be reached: the
/// seed-binding gate fires on the pre-drain, before the write guard, coin
/// selection or any signature.
struct UnreachableCoreSigner;

#[async_trait::async_trait]
impl key_wallet::signer::Signer for UnreachableCoreSigner {
    type Error = String;

    fn supported_methods(&self) -> &[key_wallet::signer::SignerMethod] {
        &[key_wallet::signer::SignerMethod::Digest]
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
        unreachable!("the seed-binding gate must fire before any funding input is signed")
    }

    async fn public_key(
        &self,
        _path: &key_wallet::DerivationPath,
    ) -> Result<dashcore::crypto::ecdsa::EcdsaPublicKey, Self::Error> {
        unreachable!("the seed-binding gate must fire before any key derivation")
    }
}

#[tokio::test]
async fn send_payment_refuses_a_wrong_seed_provider_before_the_drain() {
    use dpp::prelude::Identifier;

    let (manager, wallet, wallet_id) = wallet_with_queued_contact_crypto().await;
    assert_eq!(receiving_account_count(&manager, &wallet_id).await, 0);
    assert_eq!(drainable(&wallet).await, 1);

    let foreign = SeedCryptoProvider::from_seed(*seed_for(FOREIGN_MNEMONIC), Network::Testnet);
    let err = wallet
        .test_dashpay()
        .send_payment(
            &Identifier::from([1u8; 32]),
            &Identifier::from([2u8; 32]),
            10_000,
            None,
            &UnreachableCoreSigner,
            &foreign,
        )
        .await
        .expect_err("a payment through a provider that does not own the wallet must fail");

    std::assert_matches!(
        err,
        PlatformWalletError::SeedMismatch { .. },
        "the refusal must be the typed wrong-seed error, got: {err:?}"
    );
    assert_eq!(receiving_account_count(&manager, &wallet_id).await, 0);
    assert_eq!(drainable(&wallet).await, 1);
}

#[tokio::test]
async fn send_payment_lets_the_owning_seed_through_to_the_drain() {
    use dpp::prelude::Identifier;

    let (manager, wallet, wallet_id) = wallet_with_queued_contact_crypto().await;

    let owning = SeedCryptoProvider::from_seed(*seed_for(TEST_MNEMONIC), Network::Testnet);
    let err = wallet
        .test_dashpay()
        .send_payment(
            &Identifier::from([1u8; 32]),
            &Identifier::from([2u8; 32]),
            10_000,
            None,
            &UnreachableCoreSigner,
            &owning,
        )
        .await
        .expect_err("this fixture has no external account, so the send cannot complete");

    assert!(
        !matches!(err, PlatformWalletError::SeedMismatch { .. }),
        "the owning seed must not be refused by the gate, got: {err:?}"
    );
    assert_eq!(receiving_account_count(&manager, &wallet_id).await, 1);
    assert_eq!(drainable(&wallet).await, 0);
}

// -----------------------------------------------------------------------
// The auto-accept pass and the queue-probe race.
//
// The whole-wallet wrapper probes the queue, delegates to the gated drain,
// then runs the DIP-15 auto-accept pass. Review found that the drain
// re-probes the queue and returns `Ok(0)` WITHOUT verifying when a
// concurrent drain emptied it in between — after which the wrapper ran the
// auto-accept pass anyway. That pass re-snapshots the queue at its own
// instant, so an `AutoAccept` the recurring sweep enqueued inside the
// window was processed through a provider nobody had checked.
//
// The damage is not a failed pass: `drain_auto_accepts_until` maps a proof
// that does not verify against our re-derived key to a PERMANENT verdict
// and clears it, and marks it so the sweep's enqueue gate will not offer it
// again. A wrong seed re-derives the wrong key, so a perfectly valid proof
// is destroyed.
// -----------------------------------------------------------------------

/// Identity signer for the auto-accept pass. Must never be reached: the
/// gate fires before a single queue entry is touched.
#[derive(Debug)]
struct UnreachableIdentitySigner;

#[async_trait::async_trait]
impl dpp::identity::signer::Signer<dpp::identity::IdentityPublicKey> for UnreachableIdentitySigner {
    async fn sign(
        &self,
        _key: &dpp::identity::IdentityPublicKey,
        _data: &[u8],
    ) -> Result<dpp::platform_value::BinaryData, dpp::ProtocolError> {
        unreachable!("the seed-binding gate must fire before any auto-accept is signed")
    }

    async fn sign_create_witness(
        &self,
        _key: &dpp::identity::IdentityPublicKey,
        _data: &[u8],
    ) -> Result<dpp::address_funds::AddressWitness, dpp::ProtocolError> {
        unreachable!("the seed-binding gate must fire before any auto-accept is signed")
    }

    fn can_sign_with(&self, _key: &dpp::identity::IdentityPublicKey) -> bool {
        unreachable!("the seed-binding gate must fire before the signer is consulted")
    }
}

async fn enqueue_auto_accept(
    manager: &PlatformWalletManager<NoopPersister>,
    wallet_id: &WalletId,
    contact: u8,
) {
    use crate::changeset::{
        upsert_pending_contact_crypto, PendingContactCrypto, PendingContactCryptoOp,
    };
    use dpp::prelude::Identifier;

    let mut wm = manager.wallet_manager.write().await;
    let info = wm.get_wallet_info_mut(wallet_id).unwrap();
    let managed = info
        .identity_manager
        .managed_identity_mut(&Identifier::from([1u8; 32]))
        .unwrap();
    upsert_pending_contact_crypto(
        managed.dashpay_pending_contact_crypto_mut(),
        PendingContactCrypto {
            owner_identity_id: Identifier::from([1u8; 32]),
            contact_id: Identifier::from([contact; 32]),
            op: PendingContactCryptoOp::AutoAccept,
            enqueued_at_ms: 0,
        },
    );
}

async fn empty_the_queue(manager: &PlatformWalletManager<NoopPersister>, wallet_id: &WalletId) {
    use dpp::prelude::Identifier;

    let mut wm = manager.wallet_manager.write().await;
    let info = wm.get_wallet_info_mut(wallet_id).unwrap();
    let managed = info
        .identity_manager
        .managed_identity_mut(&Identifier::from([1u8; 32]))
        .unwrap();
    managed.dashpay_pending_contact_crypto_mut().clear();
}

#[tokio::test]
async fn the_gated_drain_reports_whether_it_verified_the_provider() {
    let (manager, wallet, wallet_id) = wallet_with_queued_contact_crypto().await;
    let owning = SeedCryptoProvider::from_seed(*seed_for(TEST_MNEMONIC), Network::Testnet);

    let (drained, binding) = wallet
        .test_dashpay()
        .drain_pending_contact_crypto_verified_reporting(&owning, None)
        .await
        .unwrap();
    assert_eq!(drained, 1);
    assert!(binding.is_verified());

    let (drained, binding) = wallet
        .test_dashpay()
        .drain_pending_contact_crypto_verified_reporting(&owning, None)
        .await
        .unwrap();
    assert_eq!(drained, 0);
    assert!(!binding.is_verified());
    let _ = (&manager, &wallet_id);
}

#[tokio::test]
async fn the_auto_accept_pass_refuses_an_unestablished_binding() {
    let (manager, wallet, wallet_id) = wallet_with_queued_contact_crypto().await;
    enqueue_auto_accept(&manager, &wallet_id, 3).await;
    let queued_before = drainable(&wallet).await;

    let foreign = SeedCryptoProvider::from_seed(*seed_for(FOREIGN_MNEMONIC), Network::Testnet);
    let err = wallet
        .test_dashpay()
        .drain_auto_accepts_verified(
            &UnreachableIdentitySigner,
            None,
            super::ProviderBinding::not_established(&foreign, wallet_id),
        )
        .await
        .expect_err("an unverified provider must not reach the auto-accept pass");

    std::assert_matches!(
        err,
        PlatformWalletError::SeedMismatch { .. },
        "the refusal must be the typed wrong-seed error, got: {err:?}"
    );
    assert_eq!(drainable(&wallet).await, queued_before);
}

#[tokio::test]
async fn a_queue_emptied_between_the_probes_does_not_let_an_auto_accept_through() {
    let (manager, wallet, wallet_id) = wallet_with_queued_contact_crypto().await;
    let foreign = SeedCryptoProvider::from_seed(*seed_for(FOREIGN_MNEMONIC), Network::Testnet);

    assert_eq!(drainable(&wallet).await, 1);

    {
        let manager = manager.clone();
        tokio::spawn(async move {
            empty_the_queue(&manager, &wallet_id).await;
        })
        .await
        .unwrap();
    }

    let (drained, binding) = wallet
        .test_dashpay()
        .drain_pending_contact_crypto_verified_reporting(&foreign, None)
        .await
        .expect("an empty queue is not an error, even for a foreign provider");
    assert_eq!(drained, 0);
    assert!(!binding.is_verified());

    enqueue_auto_accept(&manager, &wallet_id, 4).await;
    assert_eq!(drainable(&wallet).await, 1);

    let err = wallet
        .test_dashpay()
        .drain_auto_accepts_verified(&UnreachableIdentitySigner, None, binding)
        .await
        .expect_err(
            "an auto-accept enqueued after the queue probe must not be processed \
             through a provider that was never checked",
        );
    std::assert_matches!(
        err,
        PlatformWalletError::SeedMismatch { .. },
        "the refusal must be the typed wrong-seed error, got: {err:?}"
    );
    assert_eq!(drainable(&wallet).await, 1);
}

#[tokio::test]
async fn a_binding_earned_elsewhere_cannot_authorize_this_wallets_auto_accepts() {
    let (_manager_a, wallet_a, _id_a) = wallet_with_queued_contact_crypto_from(TEST_MNEMONIC).await;
    let provider_a = SeedCryptoProvider::from_seed(*seed_for(TEST_MNEMONIC), Network::Testnet);

    let (manager_b, wallet_b, id_b) =
        wallet_with_queued_contact_crypto_from(FOREIGN_MNEMONIC).await;
    enqueue_auto_accept(&manager_b, &id_b, 3).await;
    let queued_before = drainable(&wallet_b).await;

    let (_, binding) = wallet_a
        .test_dashpay()
        .drain_pending_contact_crypto_verified_reporting(&provider_a, None)
        .await
        .unwrap();
    assert!(binding.is_verified());

    let err = wallet_b
        .test_dashpay()
        .drain_auto_accepts_verified(&UnreachableIdentitySigner, None, binding)
        .await
        .expect_err("a binding earned on another wallet proves nothing here");
    std::assert_matches!(
        err,
        PlatformWalletError::SeedMismatch { .. },
        "the refusal must be the typed wrong-seed error, got: {err:?}"
    );
    assert_eq!(drainable(&wallet_b).await, queued_before);
}

#[tokio::test]
async fn a_verified_binding_carries_into_the_auto_accept_pass() {
    let (manager, wallet, wallet_id) = wallet_with_queued_contact_crypto().await;
    let owning = SeedCryptoProvider::from_seed(*seed_for(TEST_MNEMONIC), Network::Testnet);

    let (_, binding) = wallet
        .test_dashpay()
        .drain_pending_contact_crypto_verified_reporting(&owning, None)
        .await
        .unwrap();
    assert!(binding.is_verified());

    let accepted = wallet
        .test_dashpay()
        .drain_auto_accepts_verified(&UnreachableIdentitySigner, None, binding)
        .await
        .expect("a verified binding must carry into the auto-accept pass");
    assert_eq!(accepted, 0);
    let _ = (&manager, &wallet_id);
}

/// A provider that counts every consultation and then either answers from
/// the seed it was given or never answers at all — the stalled host
/// Keychain the deadline exists to survive.
struct CountingCryptoProvider {
    consulted: Arc<AtomicUsize>,
    answers_from: Option<SeedCryptoProvider>,
}

impl CountingCryptoProvider {
    fn stalled() -> (Self, Arc<AtomicUsize>) {
        let consulted = Arc::new(AtomicUsize::new(0));
        (
            Self {
                consulted: consulted.clone(),
                answers_from: None,
            },
            consulted,
        )
    }

    fn foreign() -> (Self, Arc<AtomicUsize>) {
        let consulted = Arc::new(AtomicUsize::new(0));
        (
            Self {
                consulted: consulted.clone(),
                answers_from: Some(SeedCryptoProvider::from_seed(
                    *seed_for(FOREIGN_MNEMONIC),
                    Network::Testnet,
                )),
            },
            consulted,
        )
    }
}

#[async_trait::async_trait]
impl crate::wallet::identity::network::contact_requests::ContactCryptoProvider
    for CountingCryptoProvider
{
    async fn receiving_xpub(
        &self,
        path: &key_wallet::bip32::DerivationPath,
    ) -> Result<key_wallet::bip32::ExtendedPubKey, PlatformWalletError> {
        self.consulted.fetch_add(1, Ordering::SeqCst);
        match &self.answers_from {
            Some(seed) => seed.receiving_xpub(path).await,
            None => std::future::pending().await,
        }
    }

    async fn ecdh_shared_secret(
        &self,
        _path: &key_wallet::bip32::DerivationPath,
        _peer: &secp256k1::PublicKey,
    ) -> Result<zeroize::Zeroizing<[u8; 32]>, PlatformWalletError> {
        unreachable!("the gate refuses, so no queue entry is ever derived")
    }

    async fn export_auto_accept_private_key(
        &self,
        _path: &key_wallet::bip32::DerivationPath,
    ) -> Result<EcdsaSecretKey, PlatformWalletError> {
        unreachable!("the gate refuses, so no queue entry is ever derived")
    }

    async fn account_reference(
        &self,
        _path: &key_wallet::bip32::DerivationPath,
        _compact_xpub: &[u8],
        _account_index: u32,
        _version: u32,
    ) -> Result<u32, PlatformWalletError> {
        unreachable!("the gate refuses, so no queue entry is ever derived")
    }

    async fn unmask_account_reference(
        &self,
        _path: &key_wallet::bip32::DerivationPath,
        _compact_xpub: &[u8],
        _account_reference: u32,
    ) -> Result<(u32, u32), PlatformWalletError> {
        unreachable!("the gate refuses, so no queue entry is ever derived")
    }

    async fn contact_info_seal(
        &self,
        _root_path: &key_wallet::bip32::DerivationPath,
        _derivation_index: u32,
        _contact_id: &[u8; 32],
        _private_data_plaintext: &[u8],
        _private_data_iv: &[u8; 16],
    ) -> Result<crate::wallet::identity::network::ContactInfoSealed, PlatformWalletError> {
        unreachable!("the gate refuses, so no queue entry is ever derived")
    }

    async fn contact_info_open(
        &self,
        _root_path: &key_wallet::bip32::DerivationPath,
        _derivation_index: u32,
        _enc_to_user_id: &[u8; 32],
        _private_data_blob: &[u8],
    ) -> Result<crate::wallet::identity::network::ContactInfoOpened, PlatformWalletError> {
        unreachable!("the gate refuses, so no queue entry is ever derived")
    }
}

const STALL_BUDGET: Duration = Duration::from_millis(150);

const STALL_TEST_CAP: Duration = Duration::from_secs(5);

#[tokio::test]
async fn an_expired_deadline_refuses_the_gated_drain_without_consulting_the_provider() {
    let (manager, wallet, wallet_id) = wallet_with_queued_contact_crypto().await;
    let (provider, consulted) = CountingCryptoProvider::foreign();

    let err = wallet
        .drain_pending_contact_crypto_verified(
            &provider,
            None::<&UnusedSigner>,
            Some(Instant::now()),
        )
        .await
        .expect_err("a spent deadline must refuse rather than derive");

    std::assert_matches!(
        err,
        PlatformWalletError::SeedBindingUnanswered { .. },
        "the refusal must say the check never got an answer, not claim a verdict \
         it never reached; got: {err:?}"
    );
    assert_eq!(consulted.load(Ordering::SeqCst), 0);
    assert_eq!(receiving_account_count(&manager, &wallet_id).await, 0);
    assert_eq!(drainable(&wallet).await, 1);
}

#[tokio::test]
async fn an_expired_deadline_refuses_the_auto_accept_pass_without_consulting_the_provider() {
    let (manager, wallet, wallet_id) = wallet_with_queued_contact_crypto().await;
    enqueue_auto_accept(&manager, &wallet_id, 3).await;
    let queued_before = drainable(&wallet).await;
    let (provider, consulted) = CountingCryptoProvider::foreign();

    let err = wallet
        .test_dashpay()
        .drain_auto_accepts_verified(
            &UnreachableIdentitySigner,
            Some(Instant::now()),
            super::ProviderBinding::not_established(&provider, wallet_id),
        )
        .await
        .expect_err("a spent deadline must refuse rather than derive");

    std::assert_matches!(
        err,
        PlatformWalletError::SeedBindingUnanswered { .. },
        "the refusal must say the check never got an answer; got: {err:?}"
    );
    assert_eq!(consulted.load(Ordering::SeqCst), 0);
    assert_eq!(drainable(&wallet).await, queued_before);
}

#[tokio::test]
async fn a_stalled_provider_cannot_hold_the_gated_drain_past_its_deadline() {
    let (manager, wallet, wallet_id) = wallet_with_queued_contact_crypto().await;
    let (provider, consulted) = CountingCryptoProvider::stalled();
    let deadline = Instant::now() + STALL_BUDGET;

    let refused = tokio::time::timeout(
        STALL_TEST_CAP,
        wallet.drain_pending_contact_crypto_verified(
            &provider,
            None::<&UnusedSigner>,
            Some(deadline),
        ),
    )
    .await
    .expect(
        "a provider that never answers must not hold the gated drain past its \
         deadline — startup hands one down so Platform-wallet work cannot delay \
         Core SPV",
    );

    let err = refused.expect_err("an unanswered check must fail closed");
    std::assert_matches!(
        err,
        PlatformWalletError::SeedBindingUnanswered { .. },
        "the refusal must say the check never got an answer; got: {err:?}"
    );
    assert_eq!(consulted.load(Ordering::SeqCst), 1);
    assert_eq!(receiving_account_count(&manager, &wallet_id).await, 0);
    assert_eq!(drainable(&wallet).await, 1);
}

#[tokio::test]
async fn a_stalled_provider_cannot_hold_the_auto_accept_pass_past_its_deadline() {
    let (manager, wallet, wallet_id) = wallet_with_queued_contact_crypto().await;
    enqueue_auto_accept(&manager, &wallet_id, 4).await;
    let queued_before = drainable(&wallet).await;
    let (provider, consulted) = CountingCryptoProvider::stalled();
    let deadline = Instant::now() + STALL_BUDGET;

    let refused = tokio::time::timeout(
        STALL_TEST_CAP,
        wallet.test_dashpay().drain_auto_accepts_verified(
            &UnreachableIdentitySigner,
            Some(deadline),
            super::ProviderBinding::not_established(&provider, wallet_id),
        ),
    )
    .await
    .expect("a provider that never answers must not hold the auto-accept pass either");

    let err = refused.expect_err("an unanswered check must fail closed");
    std::assert_matches!(
        err,
        PlatformWalletError::SeedBindingUnanswered { .. },
        "the refusal must say the check never got an answer; got: {err:?}"
    );
    assert_eq!(consulted.load(Ordering::SeqCst), 1);
    assert_eq!(drainable(&wallet).await, queued_before);
}

#[tokio::test]
async fn a_deadline_with_room_left_still_lets_the_owning_seed_through() {
    let (manager, wallet, wallet_id) = wallet_with_queued_contact_crypto().await;
    let owning = SeedCryptoProvider::from_seed(*seed_for(TEST_MNEMONIC), Network::Testnet);

    let drained = wallet
        .drain_pending_contact_crypto_verified(
            &owning,
            None::<&UnusedSigner>,
            Some(Instant::now() + Duration::from_secs(30)),
        )
        .await
        .expect("the wallet's own seed must bind inside a budget it fits in");

    assert_eq!(drained, 1);
    assert_eq!(receiving_account_count(&manager, &wallet_id).await, 1);
}
