use super::SeedBindingVerification;
use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use key_wallet::bip32::ChildIndex;
use key_wallet::mnemonic::Mnemonic;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Network;
use zeroize::Zeroizing;

use crate::changeset::{
    ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::error::PlatformWalletError;
use crate::events::{EventHandler, PlatformEventHandler};
use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
use crate::wallet::platform_wallet::WalletId;
use crate::PlatformWalletManager;

// Canonical all-`abandon` BIP-39 test vector.
const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";

struct NoopPersister;
impl PlatformWalletPersistence for NoopPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

struct NoopEventHandler;
impl EventHandler for NoopEventHandler {}
impl PlatformEventHandler for NoopEventHandler {}

fn make_manager() -> Arc<PlatformWalletManager<NoopPersister>> {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let persister = Arc::new(NoopPersister);
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    Arc::new(PlatformWalletManager::new(sdk, persister, event_handler))
}

fn seed_for(phrase: &str) -> Zeroizing<[u8; 64]> {
    Mnemonic::from_phrase(phrase)
        .expect("valid test mnemonic")
        .to_seed("")
}

/// The signer that resolves the wallet's own seed binds: the BIP44
/// account-0 xpub it derives matches the wallet's persisted account xpub.
#[tokio::test]
async fn verify_seed_binds_accepts_matching_signer() {
    let manager = make_manager();
    let network = Network::Testnet;
    let seed = seed_for(TEST_MNEMONIC);

    // Created external-signable (no resident key material), exactly the
    // persisted-restore posture the unlock check runs against.
    let wallet = manager
        .create_wallet_from_seed_bytes(
            network,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("wallet creation");
    assert!(
        !wallet.state().await.wallet().has_seed(),
        "precondition: wallet must be seedless / external-signable"
    );

    let crypto = SeedCryptoProvider::from_seed(*seed, network);
    wallet
        .verify_seed_binds(&crypto)
        .await
        .expect("the wallet's own seed must bind");
}

/// A signer resolving a *different* seed derives a different BIP44
/// account-0 xpub and is rejected with `SeedMismatch` — the wrong-seed
/// detection that protects against a mis-mapped Keychain slot.
#[tokio::test]
async fn verify_seed_binds_rejects_wrong_signer() {
    let manager = make_manager();
    let network = Network::Testnet;
    let seed = seed_for(TEST_MNEMONIC);

    let wallet = manager
        .create_wallet_from_seed_bytes(
            network,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("wallet creation");

    // A different mnemonic → a signer for the wrong wallet.
    let wrong_seed =
        seed_for("legal winner thank year wave sausage worth useful legal winner thank yellow");
    let wrong_crypto = SeedCryptoProvider::from_seed(*wrong_seed, network);

    let err = wallet
        .verify_seed_binds(&wrong_crypto)
        .await
        .expect_err("a signer for a different seed must be rejected");
    assert!(
        matches!(err, PlatformWalletError::SeedMismatch { .. }),
        "expected SeedMismatch, got: {err:?}"
    );
}

/// First launch (no marker): the full signer check runs, binds, and
/// returns `Verified` plus the marker for the host to persist — the
/// wallet's account-0 xpub bound to the supplied Keychain-item stamp.
#[tokio::test]
async fn verify_with_no_marker_runs_full_check_and_returns_marker() {
    let manager = make_manager();
    let network = Network::Testnet;
    let seed = seed_for(TEST_MNEMONIC);

    let wallet = manager
        .create_wallet_from_seed_bytes(
            network,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("wallet creation");

    let crypto = SeedCryptoProvider::from_seed(*seed, network);
    let (outcome, marker) = wallet
        .verify_seed_binds_with_marker(&crypto, None, Some("stamp-1"))
        .await
        .expect("the wallet's own seed must bind");
    assert_eq!(outcome, SeedBindingVerification::Verified);

    let expected_xpub = wallet
        .state()
        .await
        .wallet()
        .get_bip44_account(ChildIndex::ZERO)
        .expect("account 0")
        .account_xpub
        .to_string();
    assert_eq!(
        marker.as_deref(),
        Some(format!("{expected_xpub}|stamp-1").as_str()),
        "marker binds the account-0 xpub to the Keychain-item stamp"
    );
}

/// Later launch (marker matches the wallet's current xpub AND the current
/// Keychain-item stamp): the signer is not consulted at all — proven by
/// passing a signer for the WRONG seed, which would fail the full check,
/// and still getting `MarkerMatched`. Nothing new to persist.
#[tokio::test]
async fn verify_with_matching_marker_skips_signer() {
    let manager = make_manager();
    let network = Network::Testnet;
    let seed = seed_for(TEST_MNEMONIC);

    let wallet = manager
        .create_wallet_from_seed_bytes(
            network,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("wallet creation");
    let xpub = wallet
        .state()
        .await
        .wallet()
        .get_bip44_account(ChildIndex::ZERO)
        .expect("account 0")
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
    assert_eq!(returned, None, "a matched marker has nothing to persist");
}

/// The mnemonic Keychain item was rewritten since the marker was
/// persisted (its stamp changed): the marker must NOT match even though
/// the xpub part is current, and the full check must re-run against the
/// item's actual content — a replaced/mis-mapped mnemonic is rejected
/// with `SeedMismatch`; the original mnemonic re-verifies and hands back
/// a marker carrying the new stamp.
#[tokio::test]
async fn verify_with_changed_keychain_stamp_reruns_full_check() {
    let manager = make_manager();
    let network = Network::Testnet;
    let seed = seed_for(TEST_MNEMONIC);

    let wallet = manager
        .create_wallet_from_seed_bytes(
            network,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("wallet creation");
    let xpub = wallet
        .state()
        .await
        .wallet()
        .get_bip44_account(ChildIndex::ZERO)
        .expect("account 0")
        .account_xpub
        .to_string();
    // Marker verified while the item carried stamp-1; the item has since
    // been rewritten and now carries stamp-2.
    let marker = format!("{xpub}|stamp-1");

    // The rewrite put a DIFFERENT mnemonic in the slot → must be caught.
    let wrong_seed =
        seed_for("legal winner thank year wave sausage worth useful legal winner thank yellow");
    let wrong_crypto = SeedCryptoProvider::from_seed(*wrong_seed, network);
    let err = wallet
        .verify_seed_binds_with_marker(&wrong_crypto, Some(&marker), Some("stamp-2"))
        .await
        .expect_err("a stamp change must force the full check, catching a replaced mnemonic");
    assert!(
        matches!(err, PlatformWalletError::SeedMismatch { .. }),
        "expected SeedMismatch, got: {err:?}"
    );

    // The rewrite re-stored the SAME mnemonic → re-verifies, and the new
    // marker carries the new stamp.
    let crypto = SeedCryptoProvider::from_seed(*seed, network);
    let (outcome, returned) = wallet
        .verify_seed_binds_with_marker(&crypto, Some(&marker), Some("stamp-2"))
        .await
        .expect("the wallet's own seed must re-verify after a stamp change");
    assert_eq!(outcome, SeedBindingVerification::Verified);
    assert_eq!(returned, Some(format!("{xpub}|stamp-2")));
}

/// No Keychain stamp available: there is no safe candidate to match, so
/// the full check always runs and nothing is handed back to cache — the
/// caller keeps verifying every launch (fail-safe: cache disabled, never
/// bypassed).
#[tokio::test]
async fn verify_without_stamp_never_matches_and_returns_no_marker() {
    let manager = make_manager();
    let network = Network::Testnet;
    let seed = seed_for(TEST_MNEMONIC);

    let wallet = manager
        .create_wallet_from_seed_bytes(
            network,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("wallet creation");
    let xpub = wallet
        .state()
        .await
        .wallet()
        .get_bip44_account(ChildIndex::ZERO)
        .expect("account 0")
        .account_xpub
        .to_string();

    let crypto = SeedCryptoProvider::from_seed(*seed, network);
    let (outcome, returned) = wallet
        .verify_seed_binds_with_marker(&crypto, Some(&format!("{xpub}|stamp-1")), None)
        .await
        .expect("the wallet's own seed must bind");
    assert_eq!(
        outcome,
        SeedBindingVerification::Verified,
        "without a stamp the marker must not match"
    );
    assert_eq!(returned, None, "without a stamp there is nothing to cache");
}

/// A stale marker (wallet re-imported / xpub changed since it was written)
/// falls through to the full signer check: the right signer re-verifies
/// and hands back the fresh marker; the wrong signer is still rejected.
#[tokio::test]
async fn verify_with_stale_marker_falls_through_to_full_check() {
    let manager = make_manager();
    let network = Network::Testnet;
    let seed = seed_for(TEST_MNEMONIC);

    let wallet = manager
        .create_wallet_from_seed_bytes(
            network,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("wallet creation");
    let current_xpub = wallet
        .state()
        .await
        .wallet()
        .get_bip44_account(ChildIndex::ZERO)
        .expect("account 0")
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
    assert!(
        matches!(err, PlatformWalletError::SeedMismatch { .. }),
        "expected SeedMismatch, got: {err:?}"
    );
}

/// A wallet with no BIP44 account 0 (created without the default account
/// set) is refused with `InvalidIdentityData` — the gate has no persisted
/// xpub to bind against, so it must fail closed rather than pass silently.
#[tokio::test]
async fn verify_seed_binds_rejects_wallet_without_bip44_account() {
    let manager = make_manager();
    let network = Network::Testnet;
    let seed = seed_for(TEST_MNEMONIC);

    let wallet = manager
        .create_wallet_from_seed_bytes(network, &seed, WalletAccountCreationOptions::None, Some(0))
        .await
        .expect("wallet creation");
    assert!(
        wallet
            .state()
            .await
            .wallet()
            .get_bip44_account(ChildIndex::ZERO)
            .is_none(),
        "precondition: wallet has no BIP44 account 0"
    );

    let crypto = SeedCryptoProvider::from_seed(*seed, network);
    let err = wallet
        .verify_seed_binds(&crypto)
        .await
        .expect_err("a wallet with no BIP44 account 0 cannot be bound");
    assert!(
        matches!(err, PlatformWalletError::InvalidIdentityData(_)),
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

/// A different valid BIP-39 vector: the mis-mapped Keychain slot.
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

/// A wallet owning one identity with a single queued `RegisterReceiving`
/// op — the smallest state in which the drain has real work, and the op
/// that derives a contact receiving xpub straight from the provider with
/// no network round trip.
async fn wallet_with_queued_contact_crypto() -> (
    Arc<PlatformWalletManager<NoopPersister>>,
    Arc<crate::PlatformWallet>,
    WalletId,
) {
    wallet_with_queued_contact_crypto_from(TEST_MNEMONIC).await
}

/// [`wallet_with_queued_contact_crypto`] over an arbitrary seed, so a test
/// can hold two wallets that are genuinely different wallets.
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
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed_for(phrase),
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("wallet creation");
    let wallet_id = wallet.wallet_id();
    let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));

    let mut wm = manager.wallet_manager.write().await;
    let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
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
        .expect("add identity");
    let managed = info
        .identity_manager
        .managed_identity_mut(&Identifier::from([1u8; 32]))
        .expect("managed identity");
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

/// The DashPay receiving accounts the wallet is watching — the thing a
/// wrong-seed drain corrupts. `register_contact_account` keys its
/// existence check on `(index, us, them)` and NOT on the xpub, so an
/// account written from the wrong seed is never revisited.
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
    wallet
        .identity()
        .dashpay()
        .drainable_contact_crypto_count()
        .await
}

/// The defect: a provider resolving someone else's seed derives contact
/// receiving xpubs that are written once and never corrected, so the
/// wallet watches addresses nobody pays to. The drain must not run at all,
/// and the queue must survive intact for the next signer-present attempt.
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

    assert!(
        matches!(err, PlatformWalletError::SeedMismatch { .. }),
        "the refusal must be the typed wrong-seed error, got: {err:?}"
    );
    assert_eq!(
        receiving_account_count(&manager, &wallet_id).await,
        0,
        "not one contact account may be registered from the wrong seed"
    );
    assert_eq!(
        drainable(&wallet).await,
        1,
        "the queue must survive so the next correct-seed drain can do the work"
    );
}

/// The other half: the wallet's own seed passes the gate and the drain
/// runs. Without this the test above would also pass if the gate simply
/// refused everything.
#[tokio::test]
async fn the_owning_seed_passes_the_gate_and_the_drain_runs() {
    let (manager, wallet, wallet_id) = wallet_with_queued_contact_crypto().await;

    let owning = SeedCryptoProvider::from_seed(*seed_for(TEST_MNEMONIC), Network::Testnet);
    let drained = wallet
        .drain_pending_contact_crypto_verified(&owning, None::<&UnusedSigner>, None)
        .await
        .expect("the wallet's own seed must bind");

    assert_eq!(drained, 1, "the queued RegisterReceiving op must complete");
    assert_eq!(
        receiving_account_count(&manager, &wallet_id).await,
        1,
        "the contact receiving account must exist after a verified drain"
    );
}

/// The gate is paid for only when there is something to protect. An empty
/// queue would derive nothing, so no key material is resolved — which is
/// what keeps this affordable on a warm launch. Proven with a provider
/// that would FAIL the check: an `Ok` shows it was never consulted.
#[tokio::test]
async fn an_empty_queue_never_consults_the_provider() {
    let manager = make_manager();
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed_for(TEST_MNEMONIC),
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("wallet creation");
    assert_eq!(drainable(&wallet).await, 0);

    let foreign = SeedCryptoProvider::from_seed(*seed_for(FOREIGN_MNEMONIC), Network::Testnet);
    let drained = wallet
        .drain_pending_contact_crypto_verified(&foreign, None::<&UnusedSigner>, None)
        .await
        .expect("with nothing to drain the binding check must not run at all");
    assert_eq!(drained, 0);
}

// -----------------------------------------------------------------------
// The payment path's pre-drain.
//
// `send_payment` drains the deferred contact-crypto queue before it takes
// the write guard and before any funding input is signed. Review found it
// doing so UNVERIFIED — the third entry point to reach these ops with no
// gate, after the FFI drain and before it the iOS-only Swift check. A
// wrong-seed provider registered the contact account first and only then
// failed the send on bad signatures, so the corruption outlived the error.
// -----------------------------------------------------------------------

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

/// The failure mode: a payment made through a wrong-seed provider that
/// drains first and fails second. The drain runs `RegisterReceiving` against
/// whatever seed the provider resolves, and `register_contact_account`
/// keys its existence check on `(index, us, them)` rather than the xpub —
/// so the wrong account is written once, never revisited, and the wallet
/// permanently watches addresses nobody pays to. The failed payment is
/// recoverable; that account is not.
#[tokio::test]
async fn send_payment_refuses_a_wrong_seed_provider_before_the_drain() {
    use dpp::prelude::Identifier;

    let (manager, wallet, wallet_id) = wallet_with_queued_contact_crypto().await;
    assert_eq!(receiving_account_count(&manager, &wallet_id).await, 0);
    assert_eq!(drainable(&wallet).await, 1);

    let foreign = SeedCryptoProvider::from_seed(*seed_for(FOREIGN_MNEMONIC), Network::Testnet);
    let err = wallet
        .identity()
        .dashpay()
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

    assert!(
        matches!(err, PlatformWalletError::SeedMismatch { .. }),
        "the refusal must be the typed wrong-seed error, got: {err:?}"
    );
    assert_eq!(
        receiving_account_count(&manager, &wallet_id).await,
        0,
        "not one contact account may be registered from the wrong seed"
    );
    assert_eq!(
        drainable(&wallet).await,
        1,
        "the queue must survive so the next correct-seed drain can do the work"
    );
}

/// The other half: the wallet's own seed passes the gate on the payment
/// path too, so the pre-drain still does its job (building the contact
/// account the send needs). Without this the test above would also pass if
/// the gate simply refused every payment.
///
/// The send then fails on the missing DashPay *external* account — this
/// fixture has no contact xpub to build one from — which is precisely the
/// point: a failure PAST the gate, and a different one.
#[tokio::test]
async fn send_payment_lets_the_owning_seed_through_to_the_drain() {
    use dpp::prelude::Identifier;

    let (manager, wallet, wallet_id) = wallet_with_queued_contact_crypto().await;

    let owning = SeedCryptoProvider::from_seed(*seed_for(TEST_MNEMONIC), Network::Testnet);
    let err = wallet
        .identity()
        .dashpay()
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
    assert_eq!(
        receiving_account_count(&manager, &wallet_id).await,
        1,
        "the verified pre-drain must still build the contact receiving account"
    );
    assert_eq!(
        drainable(&wallet).await,
        0,
        "the queued op completed rather than being skipped"
    );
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

/// Queue a DIP-15 `AutoAccept` op — what the recurring contact sweep
/// enqueues when it ingests an inbound request carrying an auto-accept
/// proof.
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
    let info = wm.get_wallet_info_mut(wallet_id).expect("wallet info");
    let managed = info
        .identity_manager
        .managed_identity_mut(&Identifier::from([1u8; 32]))
        .expect("managed identity");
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

/// Stand-in for a concurrent drain on another task completing its work:
/// the queue this wallet's next probe will read is empty.
async fn empty_the_queue(manager: &PlatformWalletManager<NoopPersister>, wallet_id: &WalletId) {
    use dpp::prelude::Identifier;

    let mut wm = manager.wallet_manager.write().await;
    let info = wm.get_wallet_info_mut(wallet_id).expect("wallet info");
    let managed = info
        .identity_manager
        .managed_identity_mut(&Identifier::from([1u8; 32]))
        .expect("managed identity");
    managed.dashpay_pending_contact_crypto_mut().clear();
}

/// The gated drain must say whether it actually checked the provider. Its
/// empty-queue early-out is correct on its own terms — nothing to derive,
/// nothing to protect — but a caller reading `Ok(0)` as "the provider is
/// good" is reading something the drain never said.
#[tokio::test]
async fn the_gated_drain_reports_whether_it_verified_the_provider() {
    let (manager, wallet, wallet_id) = wallet_with_queued_contact_crypto().await;
    let owning = SeedCryptoProvider::from_seed(*seed_for(TEST_MNEMONIC), Network::Testnet);

    // Work queued → the check runs and the binding is reported.
    let (drained, binding) = wallet
        .identity()
        .dashpay()
        .drain_pending_contact_crypto_verified_reporting(&owning, None)
        .await
        .expect("the owning seed binds");
    assert_eq!(drained, 1);
    assert!(
        binding.is_verified(),
        "a drain that ran must report the provider verified"
    );

    // Queue now empty → the early-out returns without checking, and must
    // report exactly that rather than an unqualified success.
    let (drained, binding) = wallet
        .identity()
        .dashpay()
        .drain_pending_contact_crypto_verified_reporting(&owning, None)
        .await
        .expect("an empty queue is not an error");
    assert_eq!(drained, 0);
    assert!(
        !binding.is_verified(),
        "an empty-queue early-out never consulted the provider, so it must not \
             report a binding it did not establish"
    );
    let _ = (&manager, &wallet_id);
}

/// The auto-accept pass gates itself. Handed a binding that was never
/// established, it must run the check rather than trust the caller's
/// sequencing — so no interleaving of the wrapper's two passes can reach
/// an auto-accept through an unverified provider.
#[tokio::test]
async fn the_auto_accept_pass_refuses_an_unestablished_binding() {
    let (manager, wallet, wallet_id) = wallet_with_queued_contact_crypto().await;
    enqueue_auto_accept(&manager, &wallet_id, 3).await;
    let queued_before = drainable(&wallet).await;

    let foreign = SeedCryptoProvider::from_seed(*seed_for(FOREIGN_MNEMONIC), Network::Testnet);
    let err = wallet
        .identity()
        .dashpay()
        .drain_auto_accepts_verified(
            &UnreachableIdentitySigner,
            None,
            super::ProviderBinding::not_established(&foreign, wallet_id),
        )
        .await
        .expect_err("an unverified provider must not reach the auto-accept pass");

    assert!(
        matches!(err, PlatformWalletError::SeedMismatch { .. }),
        "the refusal must be the typed wrong-seed error, got: {err:?}"
    );
    assert_eq!(
        drainable(&wallet).await,
        queued_before,
        "not one queue entry may be touched — a proof cleared on a wrong-seed verify \
             is destroyed permanently, the sweep's enqueue gate never re-offers it"
    );
}

/// **The race, driven end to end.** The exact interleaving review
/// described, in the order the whole-wallet wrapper composes its two
/// passes:
///
/// 1. the wrapper probes the queue and sees work;
/// 2. a concurrent drain empties it before the gated drain looks;
/// 3. the gated drain therefore returns without verifying;
/// 4. the recurring sweep enqueues a fresh `AutoAccept` in that window;
/// 5. the auto-accept pass runs — and must refuse.
///
/// Step 2 is a real second task rather than a hope about scheduling: it is
/// awaited to completion, so the interleaving is the one under test on
/// every run instead of the one that happened to be scheduled.
///
/// Before the fix this reached `drain_auto_accepts_until` with the foreign
/// provider, because `Ok(0)` from step 3 was indistinguishable from a
/// verified drain.
#[tokio::test]
async fn a_queue_emptied_between_the_probes_does_not_let_an_auto_accept_through() {
    let (manager, wallet, wallet_id) = wallet_with_queued_contact_crypto().await;
    let foreign = SeedCryptoProvider::from_seed(*seed_for(FOREIGN_MNEMONIC), Network::Testnet);

    // 1. The wrapper's probe: nonempty, so it does not early-out.
    assert_eq!(
        drainable(&wallet).await,
        1,
        "precondition: the wrapper must see work queued"
    );

    // 2. A concurrent drain on another task empties the queue.
    {
        let manager = manager.clone();
        tokio::spawn(async move {
            empty_the_queue(&manager, &wallet_id).await;
        })
        .await
        .expect("the concurrent drain completes");
    }

    // 3. The gated drain re-probes, finds nothing, and returns UNVERIFIED.
    let (drained, binding) = wallet
        .identity()
        .dashpay()
        .drain_pending_contact_crypto_verified_reporting(&foreign, None)
        .await
        .expect("an empty queue is not an error, even for a foreign provider");
    assert_eq!(drained, 0);
    assert!(
        !binding.is_verified(),
        "the empty-queue path cannot have verified anything"
    );

    // 4. The recurring sweep enqueues a new AutoAccept inside the window.
    enqueue_auto_accept(&manager, &wallet_id, 4).await;
    assert_eq!(drainable(&wallet).await, 1);

    // 5. The auto-accept pass must refuse the unverified provider.
    let err = wallet
        .identity()
        .dashpay()
        .drain_auto_accepts_verified(&UnreachableIdentitySigner, None, binding)
        .await
        .expect_err(
            "an auto-accept enqueued after the queue probe must not be processed \
                 through a provider that was never checked",
        );
    assert!(
        matches!(err, PlatformWalletError::SeedMismatch { .. }),
        "the refusal must be the typed wrong-seed error, got: {err:?}"
    );
    assert_eq!(
        drainable(&wallet).await,
        1,
        "the freshly enqueued auto-accept must survive for the next correct-seed pass"
    );
}

/// A binding is evidence about one provider and one wallet, and may not
/// authorize a pass that is neither.
///
/// Both composition helpers are public on the exported `DashPayView`, so
/// the pairing is the caller's to get wrong: review found that a binding
/// earned by verifying provider A could be handed to an auto-accept pass
/// running provider B, which then skipped the check and derived from the
/// wrong seed — and `drain_auto_accepts_until` treats a proof that does
/// not verify against the re-derived key as PERMANENTLY failed, so a valid
/// auto-accept is destroyed and the sweep's enqueue gate never re-offers
/// it.
///
/// The provider half of that pairing is now unrepresentable: the pass
/// takes the binding instead of a provider and derives through the one
/// inside it. The wallet half is what this test drives, because two views
/// have the same type and only the recorded id separates them — a binding
/// earned on wallet A must send wallet B's pass back through the check,
/// which A's provider then fails.
#[tokio::test]
async fn a_binding_earned_elsewhere_cannot_authorize_this_wallets_auto_accepts() {
    let (_manager_a, wallet_a, _id_a) = wallet_with_queued_contact_crypto_from(TEST_MNEMONIC).await;
    let provider_a = SeedCryptoProvider::from_seed(*seed_for(TEST_MNEMONIC), Network::Testnet);

    let (manager_b, wallet_b, id_b) =
        wallet_with_queued_contact_crypto_from(FOREIGN_MNEMONIC).await;
    enqueue_auto_accept(&manager_b, &id_b, 3).await;
    let queued_before = drainable(&wallet_b).await;

    let (_, binding) = wallet_a
        .identity()
        .dashpay()
        .drain_pending_contact_crypto_verified_reporting(&provider_a, None)
        .await
        .expect("wallet A's own seed binds");
    assert!(binding.is_verified());

    let err = wallet_b
        .identity()
        .dashpay()
        .drain_auto_accepts_verified(&UnreachableIdentitySigner, None, binding)
        .await
        .expect_err("a binding earned on another wallet proves nothing here");
    assert!(
        matches!(err, PlatformWalletError::SeedMismatch { .. }),
        "the refusal must be the typed wrong-seed error, got: {err:?}"
    );
    assert_eq!(
        drainable(&wallet_b).await,
        queued_before,
        "not one queue entry may be touched — a proof cleared on a wrong-seed verify \
             is destroyed permanently"
    );
}

/// The other half: a verified binding is not re-derived. Without this the
/// gate could be satisfied by refusing every auto-accept pass.
#[tokio::test]
async fn a_verified_binding_carries_into_the_auto_accept_pass() {
    let (manager, wallet, wallet_id) = wallet_with_queued_contact_crypto().await;
    let owning = SeedCryptoProvider::from_seed(*seed_for(TEST_MNEMONIC), Network::Testnet);

    let (_, binding) = wallet
        .identity()
        .dashpay()
        .drain_pending_contact_crypto_verified_reporting(&owning, None)
        .await
        .expect("the owning seed binds");
    assert!(binding.is_verified());

    // Nothing is queued for the auto-accept pass to do, so it completes at
    // zero — the point is that it is reached at all.
    let accepted = wallet
        .identity()
        .dashpay()
        .drain_auto_accepts_verified(&UnreachableIdentitySigner, None, binding)
        .await
        .expect("a verified binding must carry into the auto-accept pass");
    assert_eq!(accepted, 0);
    let _ = (&manager, &wallet_id);
}

// -----------------------------------------------------------------------
// The deadline in front of the check.
//
// Both gated passes take a deadline, and the startup sequence hands one
// down precisely so no Platform-wallet step can hold Core SPV past its
// budget. The check itself must sit inside it: the provider is the host's
// Keychain / Keystore, and a host that never answers would hold the whole
// launch. An already-spent deadline must stop the check too, or it still
// pays for a Keychain derivation before the drain it guards would have
// stopped at its first entry.
//
// Bounding it is safe in a way bounding the drains is not: the check
// derives a public key and compares it, committing nothing on the way, so
// an abandoned check strands no work. It fails closed, which lands on the
// path the sequence already has for a refused drain — the launch reports
// the binding unverified and starts Core SPV anyway.
// -----------------------------------------------------------------------

/// A provider that counts every consultation and then either answers from
/// the seed it was given or never answers at all — the stalled host
/// Keychain the deadline exists to survive.
///
/// The count is the point: the expired-deadline tests assert the provider
/// was not reached, which no error value on its own can show.
struct CountingCryptoProvider {
    consulted: Arc<AtomicUsize>,
    /// `None` never returns.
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

    /// Answers, but from a foreign seed — so a check that runs at all
    /// fails with `SeedMismatch` rather than hanging. That is what makes
    /// "the deadline was already spent" distinguishable from "the check
    /// ran and refused".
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

/// Long enough that a machine under load cannot mistake a bounded check
/// for an unbounded one, short enough to keep the tests quick.
const STALL_BUDGET: Duration = Duration::from_millis(150);

/// If the fix is absent the call never returns, so every stall test caps
/// itself well above `STALL_BUDGET` and fails on the cap rather than
/// hanging the suite.
const STALL_TEST_CAP: Duration = Duration::from_secs(5);

/// A deadline already spent must refuse before the provider is touched.
/// Resolving the mnemonic is the expensive half on a host — at worst a
/// biometric prompt — and paying for it to guard a drain that will stop at
/// its first entry anyway is exactly the cost the budget exists to cap.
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

    assert!(
        matches!(err, PlatformWalletError::SeedBindingUnanswered { .. }),
        "the refusal must say the check never got an answer, not claim a verdict \
             it never reached; got: {err:?}"
    );
    assert_eq!(
        consulted.load(Ordering::SeqCst),
        0,
        "a spent deadline must not pay for a Keychain derivation"
    );
    assert_eq!(
        receiving_account_count(&manager, &wallet_id).await,
        0,
        "nothing may be registered from a provider that was never checked"
    );
    assert_eq!(
        drainable(&wallet).await,
        1,
        "the queue must survive for the next pass with budget to spend"
    );
}

/// The same for the auto-accept pass, which gates itself independently —
/// so it has its own spent-deadline path to get right.
#[tokio::test]
async fn an_expired_deadline_refuses_the_auto_accept_pass_without_consulting_the_provider() {
    let (manager, wallet, wallet_id) = wallet_with_queued_contact_crypto().await;
    enqueue_auto_accept(&manager, &wallet_id, 3).await;
    let queued_before = drainable(&wallet).await;
    let (provider, consulted) = CountingCryptoProvider::foreign();

    let err = wallet
        .identity()
        .dashpay()
        .drain_auto_accepts_verified(
            &UnreachableIdentitySigner,
            Some(Instant::now()),
            super::ProviderBinding::not_established(&provider, wallet_id),
        )
        .await
        .expect_err("a spent deadline must refuse rather than derive");

    assert!(
        matches!(err, PlatformWalletError::SeedBindingUnanswered { .. }),
        "the refusal must say the check never got an answer; got: {err:?}"
    );
    assert_eq!(
        consulted.load(Ordering::SeqCst),
        0,
        "a spent deadline must not pay for a Keychain derivation"
    );
    assert_eq!(
        drainable(&wallet).await,
        queued_before,
        "not one queue entry may be touched — a proof cleared on a failed verify \
             is destroyed permanently"
    );
}

/// **The finding, driven end to end.** A host Keychain that never answers
/// must not hold the launch: the gated drain the startup sequence calls
/// has to come back inside the deadline it was handed, having derived
/// nothing.
///
/// Before the fix the check awaited the provider unbounded, so this call
/// never returned and the cap below is what fails.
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
    assert!(
        matches!(err, PlatformWalletError::SeedBindingUnanswered { .. }),
        "the refusal must say the check never got an answer; got: {err:?}"
    );
    assert_eq!(
        consulted.load(Ordering::SeqCst),
        1,
        "the check must have been attempted — a deadline that refuses without \
             trying would pass this test for the wrong reason"
    );
    assert_eq!(
        receiving_account_count(&manager, &wallet_id).await,
        0,
        "nothing may be registered from a provider that never answered"
    );
    assert_eq!(
        drainable(&wallet).await,
        1,
        "the abandoned check commits nothing, so the queue survives intact"
    );
}

/// The auto-accept pass has the same exposure through the same check.
#[tokio::test]
async fn a_stalled_provider_cannot_hold_the_auto_accept_pass_past_its_deadline() {
    let (manager, wallet, wallet_id) = wallet_with_queued_contact_crypto().await;
    enqueue_auto_accept(&manager, &wallet_id, 4).await;
    let queued_before = drainable(&wallet).await;
    let (provider, consulted) = CountingCryptoProvider::stalled();
    let deadline = Instant::now() + STALL_BUDGET;

    let refused = tokio::time::timeout(
        STALL_TEST_CAP,
        wallet.identity().dashpay().drain_auto_accepts_verified(
            &UnreachableIdentitySigner,
            Some(deadline),
            super::ProviderBinding::not_established(&provider, wallet_id),
        ),
    )
    .await
    .expect("a provider that never answers must not hold the auto-accept pass either");

    let err = refused.expect_err("an unanswered check must fail closed");
    assert!(
        matches!(err, PlatformWalletError::SeedBindingUnanswered { .. }),
        "the refusal must say the check never got an answer; got: {err:?}"
    );
    assert_eq!(consulted.load(Ordering::SeqCst), 1);
    assert_eq!(
        drainable(&wallet).await,
        queued_before,
        "the abandoned check commits nothing, so the queue survives intact"
    );
}

/// The other half: a deadline with room in it changes nothing. Without
/// this the four above would all pass against a gate that refused every
/// bounded pass outright.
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

    assert_eq!(drained, 1, "the queued RegisterReceiving op must complete");
    assert_eq!(
        receiving_account_count(&manager, &wallet_id).await,
        1,
        "the contact receiving account must exist after a verified drain"
    );
}
