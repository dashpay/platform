//! Wrong-seed / wrong-wallet self-check for a seedless wallet at unlock.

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

/// How [`PlatformWallet::verify_seed_binds_with_marker`] established the
/// seed binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeedBindingVerification {
    /// The host's persisted verified-binding marker equals the wallet's
    /// current account-0 xpub combined with the current Keychain-item stamp —
    /// the binding was proven on an earlier launch and neither the xpub nor
    /// the mnemonic item has changed since, so the signer was not consulted.
    MarkerMatched,
    /// The full check ran: the account-0 xpub was derived through the signer
    /// and matched the persisted one.
    Verified,
}

/// A contact-crypto provider and what the seed-binding check said about it
/// *on this drain cycle*.
pub struct ProviderBinding<'a, C> {
    provider: &'a C,
    wallet_id: WalletId,
    state: BindingState,
}

impl<C> std::fmt::Debug for ProviderBinding<'_, C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderBinding")
            .field("wallet_id", &hex::encode(self.wallet_id))
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BindingState {
    /// `verify_seed_binds` passed for this provider.
    Verified,
    /// The check did not run — the gated drain found an empty queue and had
    /// nothing to derive.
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

    /// Whether the provider has been shown to resolve the seed of the wallet
    /// this binding was minted on.
    pub fn is_verified(&self) -> bool {
        matches!(self.state, BindingState::Verified)
    }

    fn proves(&self, wallet_id: &WalletId) -> bool {
        self.is_verified() && self.wallet_id == *wallet_id
    }
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Verify the signer behind `crypto` resolves the seed that owns this wallet.
    ///
    /// Reads the wallet's persisted BIP44 account-0 xpub and the path it was rooted at, derives the
    /// xpub at that same path through `crypto` (the host signer, which holds the seed), and
    /// compares. The wallet itself may be watch-only / external-signable — it only supplies its
    /// stored xpub, never a private key.
    pub async fn verify_seed_binds<C: ContactCryptoProvider + Sync>(
        &self,
        crypto: &C,
    ) -> Result<(), PlatformWalletError> {
        self.verify_seed_binds_with_marker(crypto, None, None)
            .await
            .map(|_| ())
    }

    /// Marker-aware variant of [`Self::verify_seed_binds`]: the derivation is a pure function of
    /// (seed, network) against a fixed persisted xpub, so its outcome cannot change between
    /// launches *while the underlying Keychain mnemonic item is untouched*.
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

    /// Refuses `seed` unless it is this wallet's: the BIP44 account-0 extended public key it
    /// derives, at the path the wallet's account was rooted at, must be the one the wallet
    /// holds, the same comparison [`Self::verify_seed_binds`] makes through a host signer.
    ///
    /// For a seed a host resolver handed over to derive wallet-scoped keys from (the keys of a
    /// new identity): a resolver mapped to the wrong wallet gives another wallet's seed, whose
    /// keys would be registered, and stored, as this wallet's. Refused as
    /// [`PlatformWalletError::SeedMismatch`]; a wallet without a BIP44 account 0 to compare
    /// with is refused as [`PlatformWalletError::InvalidIdentityData`]. Derives nothing else.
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
    /// Verify the wallet seed binding, then drain provider-only contact work and return the
    /// completed count. The whole-wallet wrapper also handles DIP-15 auto-accepts.
    ///
    /// An empty queue resolves no keys. Otherwise the binding check must precede even the first
    /// write: registration deduplicates by account and identities, not xpub. Addresses derived from
    /// a different seed would survive subsequent correct passes and silently miss payments.
    ///
    /// `deadline` limits asynchronous waiting for both verification and draining. `None` has no
    /// bound. A synchronously blocking host callback cannot be interrupted mid-poll.
    ///
    /// # Errors
    ///
    /// Any verification error, including [`PlatformWalletError::SeedMismatch`] or
    /// [`PlatformWalletError::SeedBindingUnanswered`], leaves the queue untouched for retry.
    ///
    /// The unchecked drains are crate-private:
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
    /// The refusals above are about visibility and not about the shape of the
    /// call: the same downstream crate reaches both gated boundaries — this
    /// one, and the whole-wallet wrapper that adds the auto-accept pass —
    /// without trouble.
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
        deadline: Option<std::time::Instant>,
    ) -> Result<usize, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        self.drain_pending_contact_crypto_verified_reporting(crypto, deadline)
            .await
            .map(|(drained, _)| drained)
    }

    /// [`Self::drain_pending_contact_crypto_verified`], additionally reporting
    /// whether the provider was actually put through the check.
    ///
    /// The empty-queue early-out returns without verifying — correctly, since there is nothing to
    /// derive — but that makes the return value ambiguous to a caller that wants to run *more*
    /// provider work afterwards. Review found the whole-wallet wrapper doing exactly that: it
    /// probed the queue, saw it nonempty, delegated here, and this call re-probed and found the
    /// queue emptied by a concurrent drain, so it returned `Ok(0)` unverified — after which the
    /// wrapper ran the DIP-15 auto-accept pass anyway. That pass re-snapshots the queue at its own
    /// instant, and the recurring contact sweep can enqueue an `AutoAccept` inside that window, so
    /// a brand-new entry could be processed through a provider nobody had checked. With a wrong
    /// seed the re-derived auto-accept key does not match the proof, and the mapping treats a
    /// verify failure as *permanent*: the valid proof is marked failed and dropped, so the sweep's
    /// enqueue gate never offers it again.
    pub async fn drain_pending_contact_crypto_verified_reporting<'c, C>(
        &self,
        crypto: &'c C,
        deadline: Option<std::time::Instant>,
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

    /// Run the DIP-15 auto-accept pass behind the same gate, given whatever
    /// binding a previous pass on this cycle established.
    ///
    /// The provider comes from `binding` rather than alongside it: a verdict about provider A
    /// cannot authorize a pass through provider B if there is no way to name a second provider. The
    /// check itself is still the gate — a binding that was never established, or was established
    /// for another wallet, is checked here before a single entry is touched. So the auto-accept
    /// pass cannot run through an unverified provider no matter how its caller is sequenced — which
    /// is the property the wrapper was silently relying on the drain to provide and, on the
    /// empty-queue path, not getting.
    ///
    /// There is deliberately **no** empty-queue early-out here. The queue this would probe is
    /// re-snapshotted inside `drain_auto_accepts_until` anyway, so a probe here would only re-open
    /// the same window: seeing it empty and skipping the check would leave the pass unverified for
    /// an entry enqueued a moment later. The check is cheap next to the risk, and it only runs at
    /// all once the wrapper has already seen work queued.
    ///
    /// `deadline` bounds the check it may have to run as well as the pass itself; `None` is
    /// unbounded — with the same limit the check carries, that a synchronously-blocking host
    /// resolver callback cannot be interrupted (see `establish_provider_binding`).
    ///
    /// # Errors
    ///
    /// Fails closed on every verification error, exactly as the drain does — including a check the
    /// provider did not answer inside `deadline`. The queue is untouched, so the next
    /// signer-present pass auto-accepts everything this one declined to guess at.
    pub async fn drain_auto_accepts_verified<S, C>(
        &self,
        signer: &S,
        deadline: Option<std::time::Instant>,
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
        deadline: Option<std::time::Instant>,
    ) -> Result<ProviderBinding<'c, C>, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        let unanswered = || PlatformWalletError::SeedBindingUnanswered {
            wallet_id: hex::encode(self.wallet_id),
        };
        let checked = match deadline {
            Some(deadline) => {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    Err(unanswered())
                } else {
                    tokio::time::timeout(remaining, self.verify_seed_binds(crypto))
                        .await
                        .unwrap_or_else(|_elapsed| Err(unanswered()))
                }
            }
            None => self.verify_seed_binds(crypto).await,
        };
        checked.inspect_err(|e| {
            tracing::error!(
                wallet_id = %hex::encode(self.wallet_id),
                error = %e,
                "the contact-crypto provider was not shown to bind to this wallet's seed; \
                 skipping the drain rather than deriving contact addresses that could never \
                 be corrected"
            );
        })?;
        Ok(ProviderBinding::verified(crypto, self.wallet_id))
    }
}

impl PlatformWallet {
    /// Verify the signer behind `crypto` resolves the seed that owns this wallet. Wallet-level
    /// entry point for [`IdentityWallet::verify_seed_binds`].
    pub async fn verify_seed_binds<C: ContactCryptoProvider + Sync>(
        &self,
        crypto: &C,
    ) -> Result<(), PlatformWalletError> {
        self.identity().verify_seed_binds(crypto).await
    }

    /// Marker-aware variant — see
    /// [`IdentityWallet::verify_seed_binds_with_marker`].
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

    /// The gated drain plus the DIP-15 auto-accept pass, for callers holding a
    /// whole wallet: the startup sequence and the FFI drain entry point.
    pub async fn drain_pending_contact_crypto_verified<C, S>(
        &self,
        crypto: &C,
        identity_signer: Option<&S>,
        deadline: Option<std::time::Instant>,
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
mod tests;
