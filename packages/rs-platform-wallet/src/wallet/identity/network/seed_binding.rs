//! Wrong-seed / wrong-wallet self-check for a seedless wallet at unlock and
//! before deferred contact-crypto drains.

use std::fmt;
use std::time::Instant;

use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use key_wallet::bip32::{ChildIndex, DerivationPath, ExtendedPrivKey, ExtendedPubKey};
use key_wallet::Network;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::contact_requests::ContactCryptoProvider;
use crate::wallet::identity::network::dashpay_view::DashPayView;
use crate::wallet::identity::network::identity_handle::IdentityWallet;
use crate::wallet::platform_wallet::{PlatformWallet, WalletId};

/// How [`PlatformWallet::verify_seed_binds_with_marker`] established the seed binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeedBindingVerification {
    /// Persisted marker matched the current account-0 xpub and Keychain stamp;
    /// the signer was not consulted.
    MarkerMatched,
    /// Derived account-0 xpub matched the persisted one. Persist the returned
    /// marker (when `Some`) so later launches can skip derivation.
    Verified,
}

/// A contact-crypto provider paired with the wallet and verification verdict
/// established on this drain cycle. Constructors are private so only gated
/// primitives can mint a binding.
pub struct ProviderBinding<'a, C> {
    provider: &'a C,
    wallet_id: WalletId,
    state: BindingState,
}

impl<C> fmt::Debug for ProviderBinding<'_, C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderBinding")
            .field("wallet_id", &hex::encode(self.wallet_id))
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BindingState {
    Verified,
    NotEstablished,
}

impl<'a, C> ProviderBinding<'a, C> {
    fn verified(provider: &'a C, wallet_id: WalletId) -> Self {
        Self {
            provider,
            wallet_id,
            state: BindingState::Verified,
        }
    }

    fn not_established(provider: &'a C, wallet_id: WalletId) -> Self {
        Self {
            provider,
            wallet_id,
            state: BindingState::NotEstablished,
        }
    }

    /// Whether the provider was shown to resolve the seed of the wallet this
    /// binding was minted on.
    pub fn is_verified(&self) -> bool {
        matches!(self.state, BindingState::Verified)
    }

    fn proves(&self, wallet_id: &WalletId) -> bool {
        self.is_verified() && self.wallet_id == *wallet_id
    }
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Verify the signer behind `crypto` resolves the seed that owns this wallet
    /// by comparing its derived BIP44 account-0 xpub to the wallet's persisted xpub.
    pub async fn verify_seed_binds<C: ContactCryptoProvider + Sync>(
        &self,
        crypto: &C,
    ) -> Result<(), PlatformWalletError> {
        self.verify_seed_binds_with_marker(crypto, None, None)
            .await
            .map(|_| ())
    }

    /// Marker-aware variant of [`Self::verify_seed_binds`]. When `marker`
    /// matches `"{xpub}|{keychain_stamp}"`, skips derivation and returns
    /// [`SeedBindingVerification::MarkerMatched`]; otherwise verifies via
    /// `crypto` and returns any new marker to persist.
    pub async fn verify_seed_binds_with_marker<C: ContactCryptoProvider + Sync>(
        &self,
        crypto: &C,
        marker: Option<&str>,
        keychain_stamp: Option<&str>,
    ) -> Result<(SeedBindingVerification, Option<String>), PlatformWalletError> {
        let (path, expected, _) = self.binding_account_xpub().await?;
        let candidate = keychain_stamp.map(|stamp| format!("{expected}|{stamp}"));
        if let (Some(marker), Some(candidate)) = (marker, candidate.as_deref()) {
            if marker == candidate {
                return Ok((SeedBindingVerification::MarkerMatched, None));
            }
        }

        let derived = crypto.receiving_xpub(&path).await?;
        if derived == expected {
            Ok((SeedBindingVerification::Verified, candidate))
        } else {
            Err(PlatformWalletError::SeedMismatch {
                wallet_id: hex::encode(self.wallet_id),
            })
        }
    }

    /// Refuses `seed` unless its BIP44 account-0 xpub matches this wallet's
    /// persisted account-0 xpub.
    pub async fn refuse_a_seed_of_another_wallet(
        &self,
        seed: &[u8; 64],
    ) -> Result<(), PlatformWalletError> {
        let (path, expected, network) = self.binding_account_xpub().await?;
        let master = ExtendedPrivKey::new_master(network, seed).map_err(|e| {
            PlatformWalletError::KeyDerivation(format!("could not make the seed's master key: {e}"))
        })?;
        let account = master.derive_priv(&path).map_err(|e| {
            PlatformWalletError::KeyDerivation(format!(
                "could not derive the seed's BIP44 account 0: {e}"
            ))
        })?;
        if ExtendedPubKey::from_priv(&account) == expected {
            Ok(())
        } else {
            Err(PlatformWalletError::SeedMismatch {
                wallet_id: hex::encode(self.wallet_id),
            })
        }
    }

    async fn binding_account_xpub(
        &self,
    ) -> Result<(DerivationPath, ExtendedPubKey, Network), PlatformWalletError> {
        let guard = self.wallet_manager.read().await;
        let wallet = guard
            .get_wallet(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
        let account = wallet.get_bip44_account(ChildIndex::ZERO).ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(
                "wallet has no BIP44 account 0 to verify the seed against".to_string(),
            )
        })?;
        let path = account.account_type.derivation_path(wallet.network);
        Ok((path, account.account_xpub, wallet.network))
    }
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Drain the deferred contact-crypto queue after verifying `crypto` resolves
    /// this wallet's seed. Skips verification when the queue is empty.
    ///
    /// The raw drain primitives remain crate-private so downstream crates must
    /// go through this gate:
    ///
    /// ```compile_fail,E0624
    /// use platform_wallet::wallet::identity::network::DashPayView;
    /// use platform_wallet::ContactCryptoProvider;
    ///
    /// async fn bypass<P: ContactCryptoProvider + Sync>(
    ///     view: &DashPayView<'_>,
    ///     provider: &P,
    /// ) -> usize {
    ///     view.drain_pending_contact_crypto_until(provider, None).await
    /// }
    /// ```
    ///
    /// ```compile_fail,E0624
    /// use dpp::identity::signer::Signer;
    /// use dpp::identity::IdentityPublicKey;
    /// use platform_wallet::wallet::identity::network::DashPayView;
    /// use platform_wallet::ContactCryptoProvider;
    ///
    /// async fn bypass<S, P>(view: &DashPayView<'_>, signer: &S, provider: &P) -> usize
    /// where
    ///     S: Signer<IdentityPublicKey> + Send + Sync,
    ///     P: ContactCryptoProvider + Sync,
    /// {
    ///     view.drain_auto_accepts_until(signer, provider, None).await
    /// }
    /// ```
    ///
    /// Both gated entry points are publicly callable:
    ///
    /// ```
    /// use platform_wallet::wallet::identity::network::DashPayView;
    /// use platform_wallet::ContactCryptoProvider;
    /// use platform_wallet::PlatformWalletError;
    ///
    /// async fn gated<P: ContactCryptoProvider + Sync>(
    ///     view: &DashPayView<'_>,
    ///     provider: &P,
    /// ) -> Result<usize, PlatformWalletError> {
    ///     view.drain_pending_contact_crypto_verified(provider, None).await
    /// }
    /// ```
    ///
    /// ```
    /// use dpp::identity::signer::Signer;
    /// use dpp::identity::IdentityPublicKey;
    /// use platform_wallet::{ContactCryptoProvider, PlatformWallet, PlatformWalletError};
    ///
    /// async fn gated<S, P>(
    ///     wallet: &PlatformWallet,
    ///     signer: &S,
    ///     provider: &P,
    /// ) -> Result<usize, PlatformWalletError>
    /// where
    ///     S: Signer<IdentityPublicKey> + Send + Sync,
    ///     P: ContactCryptoProvider + Sync,
    /// {
    ///     wallet
    ///         .drain_pending_contact_crypto_verified(provider, Some(signer), None)
    ///         .await
    /// }
    /// ```
    pub async fn drain_pending_contact_crypto_verified<C>(
        &self,
        crypto: &C,
        deadline: Option<Instant>,
    ) -> Result<usize, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        self.drain_pending_contact_crypto_verified_reporting(crypto, deadline)
            .await
            .map(|(drained, _)| drained)
    }

    /// [`Self::drain_pending_contact_crypto_verified`], also returning the
    /// [`ProviderBinding`] so follow-up passes know whether `crypto` was verified.
    pub async fn drain_pending_contact_crypto_verified_reporting<'c, C>(
        &self,
        crypto: &'c C,
        deadline: Option<Instant>,
    ) -> Result<(usize, ProviderBinding<'c, C>), PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        if self.drainable_contact_crypto_count().await == 0 {
            return Ok((0, ProviderBinding::not_established(crypto, self.wallet_id)));
        }

        let binding = self.establish_provider_binding(crypto, deadline).await?;
        Ok((
            self.drain_pending_contact_crypto_until(crypto, deadline)
                .await,
            binding,
        ))
    }

    /// Run the DIP-15 auto-accept pass using the provider carried in `binding`,
    /// running the seed-binding check first whenever `binding` does not already
    /// prove `self.wallet_id`.
    pub async fn drain_auto_accepts_verified<S, C>(
        &self,
        signer: &S,
        deadline: Option<Instant>,
        binding: ProviderBinding<'_, C>,
    ) -> Result<usize, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
    {
        let crypto = binding.provider;
        if !binding.proves(&self.wallet_id) {
            self.establish_provider_binding(crypto, deadline).await?;
        }
        Ok(self
            .drain_auto_accepts_until(signer, crypto, deadline)
            .await)
    }

    async fn establish_provider_binding<'c, C>(
        &self,
        crypto: &'c C,
        deadline: Option<Instant>,
    ) -> Result<ProviderBinding<'c, C>, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        let unanswered = || PlatformWalletError::SeedBindingUnanswered {
            wallet_id: hex::encode(self.wallet_id),
        };
        let checked = match deadline {
            Some(deadline) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    Err(unanswered())
                } else {
                    tokio::time::timeout(remaining, self.verify_seed_binds(crypto))
                        .await
                        .unwrap_or_else(|_| Err(unanswered()))
                }
            }
            None => self.verify_seed_binds(crypto).await,
        };
        checked.inspect_err(|e| {
            tracing::error!(
                wallet_id = %hex::encode(self.wallet_id),
                error = %e,
                "contact-crypto provider was not shown to bind to this wallet's seed; skipping drain"
            );
        })?;
        Ok(ProviderBinding::verified(crypto, self.wallet_id))
    }
}

impl PlatformWallet {
    /// Wallet-level entry point for [`IdentityWallet::verify_seed_binds`].
    pub async fn verify_seed_binds<C: ContactCryptoProvider + Sync>(
        &self,
        crypto: &C,
    ) -> Result<(), PlatformWalletError> {
        self.identity().verify_seed_binds(crypto).await
    }

    /// Wallet-level entry point for [`IdentityWallet::verify_seed_binds_with_marker`].
    pub async fn verify_seed_binds_with_marker<C: ContactCryptoProvider + Sync>(
        &self,
        crypto: &C,
        marker: Option<&str>,
        keychain_stamp: Option<&str>,
    ) -> Result<(SeedBindingVerification, Option<String>), PlatformWalletError> {
        self.identity()
            .verify_seed_binds_with_marker(crypto, marker, keychain_stamp)
            .await
    }

    /// Run both the gated contact-crypto drain and optional DIP-15 auto-accept
    /// pass, passing the [`ProviderBinding`] between them so no interleaving
    /// can process an auto-accept through an unverified provider.
    pub async fn drain_pending_contact_crypto_verified<C, S>(
        &self,
        crypto: &C,
        identity_signer: Option<&S>,
        deadline: Option<Instant>,
    ) -> Result<usize, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let dashpay = self.identity().dashpay();
        if dashpay.drainable_contact_crypto_count().await == 0 {
            return Ok(0);
        }

        let (drained, binding) = dashpay
            .drain_pending_contact_crypto_verified_reporting(crypto, deadline)
            .await?;
        let accepted = match identity_signer {
            Some(signer) => {
                dashpay
                    .drain_auto_accepts_verified(signer, deadline, binding)
                    .await?
            }
            None => 0,
        };
        Ok(drained + accepted)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::future::pending;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use dash_sdk::SdkBuilder;
    use dpp::address_funds::AddressWitness;
    use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
    use dpp::identity::signer::Signer;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{Identity, IdentityPublicKey};
    use dpp::platform_value::BinaryData;
    use dpp::prelude::Identifier;
    use dpp::ProtocolError;
    use key_wallet::bip32::{ChildIndex, DerivationPath, ExtendedPubKey};
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::signer::{Signer as CoreSigner, SignerMethod};
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Network;
    use zeroize::Zeroizing;

    use super::{ProviderBinding, SeedBindingVerification};
    use crate::changeset::{
        upsert_pending_contact_crypto, PendingContactCrypto, PendingContactCryptoOp,
    };
    use crate::error::PlatformWalletError;
    use crate::test_support::doubles::NoopEventHandler;
    use crate::wallet::identity::network::contact_requests::{
        ContactCryptoProvider, SeedCryptoProvider,
    };
    use crate::wallet::identity::network::{ContactInfoOpened, ContactInfoSealed};
    use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
    use crate::wallet::platform_wallet::{PlatformWallet, WalletId};
    use crate::PlatformWalletManager;

    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";
    const FOREIGN_MNEMONIC: &str =
        "legal winner thank year wave sausage worth useful legal winner thank yellow";
    const STALL_BUDGET: Duration = Duration::from_millis(150);
    const STALL_TEST_CAP: Duration = Duration::from_secs(5);

    fn seed_for(phrase: &str) -> Zeroizing<[u8; 64]> {
        Mnemonic::from_phrase(phrase)
            .expect("valid test mnemonic")
            .to_seed("")
    }

    fn crypto_for(phrase: &str) -> SeedCryptoProvider {
        SeedCryptoProvider::from_seed(*seed_for(phrase), Network::Testnet)
    }

    struct SeedFixture {
        manager: Arc<PlatformWalletManager<NoPlatformPersistence>>,
        wallet: Arc<PlatformWallet>,
        wallet_id: WalletId,
    }

    impl SeedFixture {
        async fn new(phrase: &str, accounts: WalletAccountCreationOptions) -> Self {
            let sdk = Arc::new(SdkBuilder::new_mock().build().expect("mock sdk"));
            let manager = Arc::new(PlatformWalletManager::new(
                sdk,
                Arc::new(NoPlatformPersistence),
                Arc::new(NoopEventHandler),
            ));
            let wallet = manager
                .create_wallet_from_seed_bytes(
                    Network::Testnet,
                    &seed_for(phrase),
                    accounts,
                    Some(0),
                )
                .await
                .expect("wallet creation");
            let wallet_id = wallet.wallet_id();
            Self {
                manager,
                wallet,
                wallet_id,
            }
        }

        async fn with_queued_op(phrase: &str) -> Self {
            let fx = Self::new(phrase, WalletAccountCreationOptions::Default).await;
            let persister = WalletPersister::new(fx.wallet_id, Arc::new(NoPlatformPersistence));
            let mut wm = fx.manager.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&fx.wallet_id).expect("wallet info");
            info.identity_manager
                .add_identity(
                    Identity::V0(IdentityV0 {
                        id: Identifier::from([1u8; 32]),
                        public_keys: BTreeMap::new(),
                        balance: 0,
                        revision: 0,
                    }),
                    0,
                    fx.wallet_id,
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
            fx
        }

        async fn account0_xpub(&self) -> String {
            self.wallet
                .state()
                .await
                .wallet()
                .get_bip44_account(ChildIndex::ZERO)
                .expect("account 0")
                .account_xpub
                .to_string()
        }

        async fn receiving_accounts(&self) -> usize {
            let wm = self.manager.wallet_manager.read().await;
            wm.get_wallet_info(&self.wallet_id)
                .map(|info| info.core_wallet.accounts.dashpay_receival_accounts.len())
                .unwrap_or(0)
        }

        async fn drainable(&self) -> usize {
            self.wallet
                .identity()
                .dashpay()
                .drainable_contact_crypto_count()
                .await
        }

        async fn enqueue_auto_accept(&self, contact: u8) {
            let mut wm = self.manager.wallet_manager.write().await;
            let managed = wm
                .get_wallet_info_mut(&self.wallet_id)
                .expect("wallet info")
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

        async fn clear_queue(&self) {
            let mut wm = self.manager.wallet_manager.write().await;
            wm.get_wallet_info_mut(&self.wallet_id)
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&Identifier::from([1u8; 32]))
                .expect("managed identity")
                .dashpay_pending_contact_crypto_mut()
                .clear();
        }
    }

    #[derive(Debug)]
    struct UnreachableIdentitySigner;

    #[async_trait::async_trait]
    impl Signer<IdentityPublicKey> for UnreachableIdentitySigner {
        async fn sign(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            unreachable!("gate must fire before signing")
        }

        async fn sign_create_witness(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            unreachable!("gate must fire before witness signing")
        }

        fn can_sign_with(&self, _key: &IdentityPublicKey) -> bool {
            unreachable!("gate must fire before signer is consulted")
        }
    }

    struct UnreachableCoreSigner;

    #[async_trait::async_trait]
    impl CoreSigner for UnreachableCoreSigner {
        type Error = String;

        fn supported_methods(&self) -> &[SignerMethod] {
            &[SignerMethod::Digest]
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
            unreachable!("seed-binding gate must fire before funding signing")
        }

        async fn public_key(
            &self,
            _path: &key_wallet::DerivationPath,
        ) -> Result<dashcore::crypto::ecdsa::EcdsaPublicKey, Self::Error> {
            unreachable!("seed-binding gate must fire before key derivation")
        }
    }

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
                    answers_from: Some(crypto_for(FOREIGN_MNEMONIC)),
                },
                consulted,
            )
        }
    }

    #[async_trait::async_trait]
    impl ContactCryptoProvider for CountingCryptoProvider {
        async fn receiving_xpub(
            &self,
            path: &DerivationPath,
        ) -> Result<ExtendedPubKey, PlatformWalletError> {
            self.consulted.fetch_add(1, Ordering::SeqCst);
            match &self.answers_from {
                Some(seed) => seed.receiving_xpub(path).await,
                None => pending().await,
            }
        }

        async fn ecdh_shared_secret(
            &self,
            _path: &DerivationPath,
            _peer: &secp256k1::PublicKey,
        ) -> Result<Zeroizing<[u8; 32]>, PlatformWalletError> {
            unreachable!("gate refuses before derivation")
        }

        async fn export_auto_accept_private_key(
            &self,
            _path: &DerivationPath,
        ) -> Result<EcdsaSecretKey, PlatformWalletError> {
            unreachable!("gate refuses before derivation")
        }

        async fn account_reference(
            &self,
            _path: &DerivationPath,
            _compact_xpub: &[u8],
            _account_index: u32,
            _version: u32,
        ) -> Result<u32, PlatformWalletError> {
            unreachable!("gate refuses before derivation")
        }

        async fn unmask_account_reference(
            &self,
            _path: &DerivationPath,
            _compact_xpub: &[u8],
            _account_reference: u32,
        ) -> Result<(u32, u32), PlatformWalletError> {
            unreachable!("gate refuses before derivation")
        }

        async fn contact_info_seal(
            &self,
            _root_path: &DerivationPath,
            _derivation_index: u32,
            _contact_id: &[u8; 32],
            _private_data_plaintext: &[u8],
            _private_data_iv: &[u8; 16],
        ) -> Result<ContactInfoSealed, PlatformWalletError> {
            unreachable!("gate refuses before derivation")
        }

        async fn contact_info_open(
            &self,
            _root_path: &DerivationPath,
            _derivation_index: u32,
            _enc_to_user_id: &[u8; 32],
            _private_data_blob: &[u8],
        ) -> Result<ContactInfoOpened, PlatformWalletError> {
            unreachable!("gate refuses before derivation")
        }
    }

    #[tokio::test]
    async fn verify_seed_binds_accepts_matching_and_rejects_foreign_or_missing_account() {
        let fx = SeedFixture::new(TEST_MNEMONIC, WalletAccountCreationOptions::Default).await;
        assert!(!fx.wallet.state().await.wallet().has_seed());
        fx.wallet
            .verify_seed_binds(&crypto_for(TEST_MNEMONIC))
            .await
            .expect("own seed binds");

        let err = fx
            .wallet
            .verify_seed_binds(&crypto_for(FOREIGN_MNEMONIC))
            .await
            .expect_err("foreign seed rejected");
        assert!(matches!(err, PlatformWalletError::SeedMismatch { .. }));

        let no_acct = SeedFixture::new(TEST_MNEMONIC, WalletAccountCreationOptions::None).await;
        assert!(no_acct
            .wallet
            .state()
            .await
            .wallet()
            .get_bip44_account(ChildIndex::ZERO)
            .is_none());
        let err = no_acct
            .wallet
            .verify_seed_binds(&crypto_for(TEST_MNEMONIC))
            .await
            .expect_err("wallet without account 0 refused");
        assert!(matches!(err, PlatformWalletError::InvalidIdentityData(_)));
    }

    #[tokio::test]
    async fn verify_seed_binds_with_marker_caches_and_invalidates_on_stamp_or_xpub_change() {
        let fx = SeedFixture::new(TEST_MNEMONIC, WalletAccountCreationOptions::Default).await;
        let xpub = fx.account0_xpub().await;
        let owning = crypto_for(TEST_MNEMONIC);
        let foreign = crypto_for(FOREIGN_MNEMONIC);

        // First launch: full verify returns marker bound to xpub + stamp.
        let (outcome, marker) = fx
            .wallet
            .verify_seed_binds_with_marker(&owning, None, Some("stamp-1"))
            .await
            .unwrap();
        assert_eq!(outcome, SeedBindingVerification::Verified);
        let marker = marker.expect("marker returned");
        assert_eq!(marker, format!("{xpub}|stamp-1"));

        // Matching marker + stamp skips signer (proven with foreign crypto).
        let (outcome, returned) = fx
            .wallet
            .verify_seed_binds_with_marker(&foreign, Some(&marker), Some("stamp-1"))
            .await
            .unwrap();
        assert_eq!(outcome, SeedBindingVerification::MarkerMatched);
        assert_eq!(returned, None);

        // Changed stamp forces full check: foreign fails, owning re-verifies with new stamp.
        let err = fx
            .wallet
            .verify_seed_binds_with_marker(&foreign, Some(&marker), Some("stamp-2"))
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformWalletError::SeedMismatch { .. }));
        let (outcome, returned) = fx
            .wallet
            .verify_seed_binds_with_marker(&owning, Some(&marker), Some("stamp-2"))
            .await
            .unwrap();
        assert_eq!(outcome, SeedBindingVerification::Verified);
        assert_eq!(returned, Some(format!("{xpub}|stamp-2")));

        // No stamp: never matches, never returns a marker.
        let (outcome, returned) = fx
            .wallet
            .verify_seed_binds_with_marker(&owning, Some(&marker), None)
            .await
            .unwrap();
        assert_eq!(outcome, SeedBindingVerification::Verified);
        assert_eq!(returned, None);

        // Stale marker (wrong xpub): falls through to full check.
        let (outcome, returned) = fx
            .wallet
            .verify_seed_binds_with_marker(&owning, Some("stale-marker"), Some("stamp-1"))
            .await
            .unwrap();
        assert_eq!(outcome, SeedBindingVerification::Verified);
        assert_eq!(returned, Some(format!("{xpub}|stamp-1")));
        let err = fx
            .wallet
            .verify_seed_binds_with_marker(&foreign, Some("stale-marker"), Some("stamp-1"))
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformWalletError::SeedMismatch { .. }));
    }

    #[tokio::test]
    async fn gated_drain_refuses_foreign_runs_owning_and_skips_empty_queue() {
        let fx = SeedFixture::with_queued_op(TEST_MNEMONIC).await;
        assert_eq!(fx.receiving_accounts().await, 0);
        assert_eq!(fx.drainable().await, 1);

        // Foreign seed refused; queue and accounts untouched.
        let err = fx
            .wallet
            .drain_pending_contact_crypto_verified(
                &crypto_for(FOREIGN_MNEMONIC),
                None::<&UnreachableIdentitySigner>,
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformWalletError::SeedMismatch { .. }));
        assert_eq!(fx.receiving_accounts().await, 0);
        assert_eq!(fx.drainable().await, 1);

        // Owning seed passes gate and drains.
        let drained = fx
            .wallet
            .drain_pending_contact_crypto_verified(
                &crypto_for(TEST_MNEMONIC),
                None::<&UnreachableIdentitySigner>,
                None,
            )
            .await
            .unwrap();
        assert_eq!(drained, 1);
        assert_eq!(fx.receiving_accounts().await, 1);

        // Empty queue never consults provider (foreign succeeds with 0).
        let empty = SeedFixture::new(TEST_MNEMONIC, WalletAccountCreationOptions::Default).await;
        let drained = empty
            .wallet
            .drain_pending_contact_crypto_verified(
                &crypto_for(FOREIGN_MNEMONIC),
                None::<&UnreachableIdentitySigner>,
                None,
            )
            .await
            .unwrap();
        assert_eq!(drained, 0);
    }

    #[tokio::test]
    async fn send_payment_gates_pre_drain_on_seed_binding() {
        let fx = SeedFixture::with_queued_op(TEST_MNEMONIC).await;
        let err = fx
            .wallet
            .identity()
            .dashpay()
            .send_payment(
                &Identifier::from([1u8; 32]),
                &Identifier::from([2u8; 32]),
                10_000,
                None,
                &UnreachableCoreSigner,
                &crypto_for(FOREIGN_MNEMONIC),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformWalletError::SeedMismatch { .. }));
        assert_eq!(fx.receiving_accounts().await, 0);
        assert_eq!(fx.drainable().await, 1);

        // Owning seed clears pre-drain and only fails later on missing external account.
        let err = fx
            .wallet
            .identity()
            .dashpay()
            .send_payment(
                &Identifier::from([1u8; 32]),
                &Identifier::from([2u8; 32]),
                10_000,
                None,
                &UnreachableCoreSigner,
                &crypto_for(TEST_MNEMONIC),
            )
            .await
            .unwrap_err();
        assert!(!matches!(err, PlatformWalletError::SeedMismatch { .. }));
        assert_eq!(fx.receiving_accounts().await, 1);
        assert_eq!(fx.drainable().await, 0);
    }

    #[tokio::test]
    async fn provider_binding_reports_verification_and_gates_auto_accepts() {
        let fx = SeedFixture::with_queued_op(TEST_MNEMONIC).await;
        let owning = crypto_for(TEST_MNEMONIC);

        let (drained, binding) = fx
            .wallet
            .identity()
            .dashpay()
            .drain_pending_contact_crypto_verified_reporting(&owning, None)
            .await
            .unwrap();
        assert_eq!(drained, 1);
        assert!(binding.is_verified());

        // Verified binding carries into auto-accept pass without re-checking.
        let accepted = fx
            .wallet
            .identity()
            .dashpay()
            .drain_auto_accepts_verified(&UnreachableIdentitySigner, None, binding)
            .await
            .unwrap();
        assert_eq!(accepted, 0);

        // Empty queue returns unverified binding.
        let (drained, binding) = fx
            .wallet
            .identity()
            .dashpay()
            .drain_pending_contact_crypto_verified_reporting(&owning, None)
            .await
            .unwrap();
        assert_eq!(drained, 0);
        assert!(!binding.is_verified());

        // Unestablished binding forces verification and rejects foreign seed.
        fx.enqueue_auto_accept(3).await;
        let queued = fx.drainable().await;
        let foreign = crypto_for(FOREIGN_MNEMONIC);
        let err = fx
            .wallet
            .identity()
            .dashpay()
            .drain_auto_accepts_verified(
                &UnreachableIdentitySigner,
                None,
                ProviderBinding::not_established(&foreign, fx.wallet_id),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformWalletError::SeedMismatch { .. }));
        assert_eq!(fx.drainable().await, queued);
    }

    #[tokio::test]
    async fn queue_emptied_between_probes_and_cross_wallet_bindings_cannot_bypass_auto_accept_gate()
    {
        // Interleaving: queue drained concurrently between probe and drain, then AutoAccept enqueued.
        let fx = SeedFixture::with_queued_op(TEST_MNEMONIC).await;
        let foreign = crypto_for(FOREIGN_MNEMONIC);
        assert_eq!(fx.drainable().await, 1);

        let manager = fx.manager.clone();
        let wallet_id = fx.wallet_id;
        tokio::spawn(async move {
            let mut wm = manager.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity_mut(&Identifier::from([1u8; 32]))
                .unwrap()
                .dashpay_pending_contact_crypto_mut()
                .clear();
        })
        .await
        .unwrap();

        let (drained, binding) = fx
            .wallet
            .identity()
            .dashpay()
            .drain_pending_contact_crypto_verified_reporting(&foreign, None)
            .await
            .unwrap();
        assert_eq!(drained, 0);
        assert!(!binding.is_verified());

        fx.enqueue_auto_accept(4).await;
        let err = fx
            .wallet
            .identity()
            .dashpay()
            .drain_auto_accepts_verified(&UnreachableIdentitySigner, None, binding)
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformWalletError::SeedMismatch { .. }));
        assert_eq!(fx.drainable().await, 1);

        // Cross-wallet isolation: binding earned on wallet A does not authorize wallet B.
        let fx_a = SeedFixture::with_queued_op(TEST_MNEMONIC).await;
        let provider_a = crypto_for(TEST_MNEMONIC);
        let fx_b = SeedFixture::with_queued_op(FOREIGN_MNEMONIC).await;
        fx_b.enqueue_auto_accept(3).await;
        let queued_b = fx_b.drainable().await;

        let (_, binding_a) = fx_a
            .wallet
            .identity()
            .dashpay()
            .drain_pending_contact_crypto_verified_reporting(&provider_a, None)
            .await
            .unwrap();
        assert!(binding_a.is_verified());

        let err = fx_b
            .wallet
            .identity()
            .dashpay()
            .drain_auto_accepts_verified(&UnreachableIdentitySigner, None, binding_a)
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformWalletError::SeedMismatch { .. }));
        assert_eq!(fx_b.drainable().await, queued_b);
        fx.clear_queue().await;
    }

    #[tokio::test]
    async fn deadline_bounds_expired_stalled_and_live_seed_binding_checks() {
        // Expired deadline: neither drain nor auto-accept consults provider.
        let fx = SeedFixture::with_queued_op(TEST_MNEMONIC).await;
        let (provider, consulted) = CountingCryptoProvider::foreign();
        let err = fx
            .wallet
            .drain_pending_contact_crypto_verified(
                &provider,
                None::<&UnreachableIdentitySigner>,
                Some(Instant::now()),
            )
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            PlatformWalletError::SeedBindingUnanswered { .. }
        ));
        assert_eq!(consulted.load(Ordering::SeqCst), 0);
        assert_eq!(fx.receiving_accounts().await, 0);
        assert_eq!(fx.drainable().await, 1);

        fx.enqueue_auto_accept(3).await;
        let queued = fx.drainable().await;
        let err = fx
            .wallet
            .identity()
            .dashpay()
            .drain_auto_accepts_verified(
                &UnreachableIdentitySigner,
                Some(Instant::now()),
                ProviderBinding::not_established(&provider, fx.wallet_id),
            )
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            PlatformWalletError::SeedBindingUnanswered { .. }
        ));
        assert_eq!(consulted.load(Ordering::SeqCst), 0);
        assert_eq!(fx.drainable().await, queued);

        // Stalled provider: times out within deadline for both drain and auto-accept.
        let (stalled, stalled_hits) = CountingCryptoProvider::stalled();
        let res = tokio::time::timeout(
            STALL_TEST_CAP,
            fx.wallet.drain_pending_contact_crypto_verified(
                &stalled,
                None::<&UnreachableIdentitySigner>,
                Some(Instant::now() + STALL_BUDGET),
            ),
        )
        .await
        .expect("drain must not hang past deadline");
        assert!(matches!(
            res.unwrap_err(),
            PlatformWalletError::SeedBindingUnanswered { .. }
        ));
        assert_eq!(stalled_hits.load(Ordering::SeqCst), 1);
        assert_eq!(fx.receiving_accounts().await, 0);

        let (stalled_aa, stalled_aa_hits) = CountingCryptoProvider::stalled();
        let res = tokio::time::timeout(
            STALL_TEST_CAP,
            fx.wallet.identity().dashpay().drain_auto_accepts_verified(
                &UnreachableIdentitySigner,
                Some(Instant::now() + STALL_BUDGET),
                ProviderBinding::not_established(&stalled_aa, fx.wallet_id),
            ),
        )
        .await
        .expect("auto-accept must not hang past deadline");
        assert!(matches!(
            res.unwrap_err(),
            PlatformWalletError::SeedBindingUnanswered { .. }
        ));
        assert_eq!(stalled_aa_hits.load(Ordering::SeqCst), 1);
        assert_eq!(fx.drainable().await, queued);

        // Live deadline with room left succeeds normally.
        let live = SeedFixture::with_queued_op(TEST_MNEMONIC).await;
        let drained = live
            .wallet
            .drain_pending_contact_crypto_verified(
                &crypto_for(TEST_MNEMONIC),
                None::<&UnreachableIdentitySigner>,
                Some(Instant::now() + Duration::from_secs(30)),
            )
            .await
            .unwrap();
        assert_eq!(drained, 1);
        assert_eq!(live.receiving_accounts().await, 1);
    }
}
