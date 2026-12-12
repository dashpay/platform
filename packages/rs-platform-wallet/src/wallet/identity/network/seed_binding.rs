//! Wrong-seed / wrong-wallet self-check for a seedless wallet at unlock.
//!
//! The persisted-restore path rehydrates every wallet external-signable —
//! per-account xpubs only, no resident key material. Signing runs through the
//! host's Keychain-backed signer rather than a seed grafted onto the wallet.
//! Before trusting that signer, the host verifies it actually resolves *this*
//! wallet's seed: derive the BIP44 account-0 extended public key through the
//! signer and compare it to the wallet's persisted account xpub. A mis-mapped
//! Keychain slot — the signer resolving some other wallet's mnemonic — derives
//! a different xpub and is refused, so it can never sign for the wrong wallet.
//! This is the wrong-seed detection without ever holding a resident seed.
//!
//! The check is also the gate in front of the deferred contact-crypto drain —
//! see [`DashPayView::drain_pending_contact_crypto_verified`] and
//! [`DashPayView::drain_auto_accepts_verified`], the two primitives every
//! provider-deriving pass goes through so no caller can forget the check, and
//! [`PlatformWallet::drain_pending_contact_crypto_verified`], the whole-wallet
//! wrapper that runs both.
//!
//! Each primitive gates itself and returns a [`ProviderBinding`] — the
//! provider it checked, tied to the wallet it checked it against — so a caller
//! sequencing two of them carries the verified provider forward instead of
//! re-deriving the conclusion from a queue probe that may since have gone
//! stale.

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
    /// and matched the persisted one. The host should persist the returned
    /// marker (when one is handed back) so later launches can skip the
    /// derivation.
    Verified,
}

/// A contact-crypto provider and what the seed-binding check said about it
/// *on this drain cycle*.
///
/// This exists because "the queue was empty a moment ago" is not the same
/// statement as "this provider owns this wallet", and the gated drain returns
/// the first while its callers were reading it as the second. Every gated
/// primitive in this module returns one, and every pass that would derive key
/// material through the provider takes one — so the fact of verification
/// travels with the value instead of being re-inferred from a queue probe that
/// has already gone stale.
///
/// It carries the provider itself rather than a verdict about one, because a
/// verdict alone says nothing about which provider the pass that consumes it
/// will use. Both composition helpers are public on the exported
/// [`DashPayView`], so a caller could verify with provider A and hand the
/// binding to a pass running provider B: B would skip the check, derive from
/// the wrong seed, and turn a valid auto-accept proof into a permanent
/// failure. The pass now derives through the borrowed provider inside the
/// binding, so the provider that was checked and the provider that is used are
/// the same value by construction.
///
/// The wallet is carried for the same reason and checked at the point of use:
/// the two wallets' views have the same type, so nothing but the id can tell a
/// binding earned for one from a binding earned for the other. A binding that
/// does not match re-runs the check rather than being refused, which is the
/// same fail-safe shape as an unestablished one.
///
/// It cannot be forged: the two constructors are private to this module, so
/// only a primitive that actually ran (or skipped) the check can mint one.
pub struct ProviderBinding<'a, C> {
    /// The provider the check was run against — and the one the pass this
    /// binding authorizes derives through.
    provider: &'a C,
    /// The wallet the check was run for.
    wallet_id: WalletId,
    /// What the check said.
    state: BindingState,
}

// Manual: a derive would bound `C: Debug`, and the provider is a host
// Keychain handle that has no business being formatted anyway.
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
    /// nothing to derive. **Not** a licence to run further provider work: the
    /// queue can be refilled at any instant by the recurring contact sweep.
    NotEstablished,
}

impl<'a, C> ProviderBinding<'a, C> {
    /// The provider passed the seed-binding check for `wallet_id`.
    fn verified(provider: &'a C, wallet_id: WalletId) -> Self {
        Self {
            provider,
            wallet_id,
            state: BindingState::Verified,
        }
    }

    /// The check did not run.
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

    /// Whether this binding is evidence about `wallet_id` specifically. A
    /// binding earned on another wallet proves nothing here, however verified
    /// it is over there.
    fn proves(&self, wallet_id: &WalletId) -> bool {
        self.is_verified() && self.wallet_id == *wallet_id
    }
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Verify the signer behind `crypto` resolves the seed that owns this wallet.
    ///
    /// Reads the wallet's persisted BIP44 account-0 xpub and the path it was
    /// rooted at, derives the xpub at that same path through `crypto` (the host
    /// signer, which holds the seed), and compares. The wallet itself may be
    /// watch-only / external-signable — it only supplies its stored xpub, never
    /// a private key.
    ///
    /// Returns [`PlatformWalletError::SeedMismatch`] if the derived xpub differs
    /// from the persisted one (the signer is mapped to the wrong wallet), so a
    /// wrong-seed signer fails loud at unlock instead of silently signing for a
    /// wallet it does not own.
    pub async fn verify_seed_binds<C: ContactCryptoProvider + Sync>(
        &self,
        crypto: &C,
    ) -> Result<(), PlatformWalletError> {
        self.verify_seed_binds_with_marker(crypto, None, None)
            .await
            .map(|_| ())
    }

    /// Marker-aware variant of [`Self::verify_seed_binds`]: the derivation is a
    /// pure function of (seed, network) against a fixed persisted xpub, so its
    /// outcome cannot change between launches *while the underlying Keychain
    /// mnemonic item is untouched*. After one successful verify the host
    /// persists the returned marker and passes it back on later launches
    /// together with `keychain_stamp`, an opaque identity/generation stamp of
    /// the mnemonic Keychain item (e.g. its creation+modification dates) that
    /// changes on every write to that item. The marker binds BOTH the wallet's
    /// account-0 xpub AND the stamp, so a match proves the previously verified
    /// mnemonic item is still the one in the Keychain — only then is the
    /// signer skipped (no mnemonic resolution, no derivation). A rewritten or
    /// re-created mnemonic item changes the stamp and falls through to the
    /// full signer check, exactly like a first launch or wallet re-import.
    ///
    /// Returns the outcome plus the marker to persist: `Some` only when a
    /// full verification ran, bound, and a stamp was supplied (without a
    /// stamp there is nothing safe to cache — the caller keeps verifying
    /// every launch). Errors exactly like [`Self::verify_seed_binds`] when
    /// the full check runs and fails.
    pub async fn verify_seed_binds_with_marker<C: ContactCryptoProvider + Sync>(
        &self,
        crypto: &C,
        marker: Option<&str>,
        keychain_stamp: Option<&str>,
    ) -> Result<(SeedBindingVerification, Option<String>), PlatformWalletError> {
        // Read the binding xpub and its exact derivation path from the same
        // account, so the two can never drift. The lock is not held across the
        // signer's `.await`.
        let (path, expected, _) = self.binding_account_xpub().await?;

        // The only marker that can match is the one for the CURRENT xpub and
        // the CURRENT Keychain item stamp. No stamp → no candidate → the full
        // check below always runs (fail-safe: cache disabled, not bypassed).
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
                wallet_id: hex::encode(self.core.wallet_id),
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
                wallet_id: hex::encode(self.core.wallet_id),
            })
        }
    }

    /// The wallet's BIP44 account-0 derivation path, its persisted extended public key and the
    /// wallet's network, read together so they cannot drift: what a seed is checked against.
    async fn binding_account_xpub(
        &self,
    ) -> Result<(DerivationPath, ExtendedPubKey, Network), PlatformWalletError> {
        let guard = self.core.wallet_manager.read().await;
        let wallet = guard
            .get_wallet(&self.core.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.core.wallet_id)))?;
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
    /// Drain the deferred contact-crypto queue, but only through a provider
    /// that has been shown to resolve this wallet's seed.
    ///
    /// Runs the provider-only ops behind the gate — the crate-private
    /// `drain_pending_contact_crypto_until` primitive — and returns the
    /// completed count. `deadline` bounds the gate and the drain alike, so
    /// neither can hold a caller past its budget; `None` is unbounded. The
    /// bound is on async waiting only — a host resolver callback that blocks
    /// synchronously inside one poll is not interruptible, see
    /// `establish_provider_binding`.
    ///
    /// This is the **innermost** gated primitive — the one every drain reaches,
    /// whatever handle the caller is holding. The startup sequence and the FFI
    /// drain entry point arrive via
    /// [`PlatformWallet::drain_pending_contact_crypto_verified`], which adds
    /// the DIP-15 auto-accept pass behind the same gate; the payment path
    /// ([`Self::send_payment`]) calls this one directly, because a
    /// `DashPayView` is what it has in hand.
    ///
    /// # Why the gate lives here
    ///
    /// Everything the drain derives comes from whatever seed the provider
    /// resolves, and none of it is authenticated. A provider mapped to the
    /// wrong wallet derives contact receiving xpubs from the wrong seed, and
    /// `register_contact_account` keys its existence check on `(index, us,
    /// them)` rather than on the xpub — so the wrong addresses are written
    /// once and every later correct-seed pass no-ops. The corruption is
    /// permanent and its only symptom is payments that never arrive.
    ///
    /// Putting the check in each client is what lets a client forget it: iOS
    /// enforced it in its Swift wrapper while the FFI drain entry point had no
    /// gate at all, so a JNI binding written against that entry point
    /// inherited the bug rather than the rule. Review found the same shape a
    /// third time on the payment path, which drained unverified before any
    /// funding-input signing could fail on the wrong seed. Hosting the gate on
    /// `DashPayView` — the handle the drain itself lives on — is what removes
    /// the last place it could be omitted from: there is no way to reach the
    /// drain with a provider that has not been through it.
    ///
    /// # Cost
    ///
    /// Proportional to the risk: an empty queue would derive nothing, so there
    /// is no wrong-seed write to prevent and the check is skipped entirely —
    /// a warm launch with nothing queued resolves no key material at all. The
    /// auto-accept pass rides the same queue, so the outer wrapper's early-out
    /// on an empty queue covers both.
    ///
    /// # Errors
    ///
    /// Fails closed on **every** verification error, not only on
    /// [`PlatformWalletError::SeedMismatch`]: a provider that cannot answer has
    /// not been shown to own this wallet, and neither has one that cannot
    /// answer inside `deadline`
    /// ([`PlatformWalletError::SeedBindingUnanswered`]). Skipping costs nothing
    /// that is not recoverable — the queue is untouched, so the next
    /// signer-present drain completes exactly the work this one declined to
    /// guess at.
    ///
    /// # Why the raw drain cannot be reached from outside this crate
    ///
    /// `DashPayView` is publicly re-exported, so "the gate is the only way in"
    /// has to be a property of the type rather than a convention the callers
    /// keep. The two unchecked primitives —
    /// `drain_pending_contact_crypto_until` and `drain_auto_accepts_until` —
    /// are therefore crate-private, and a downstream crate cannot name either
    /// of them:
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
    /// The empty-queue early-out returns without verifying — correctly, since
    /// there is nothing to derive — but that makes the return value ambiguous
    /// to a caller that wants to run *more* provider work afterwards. Review
    /// found the whole-wallet wrapper doing exactly that: it probed the queue,
    /// saw it nonempty, delegated here, and this call re-probed and found the
    /// queue emptied by a concurrent drain, so it returned `Ok(0)` unverified —
    /// after which the wrapper ran the DIP-15 auto-accept pass anyway. That
    /// pass re-snapshots the queue at its own instant, and the recurring
    /// contact sweep can enqueue an `AutoAccept` inside that window, so a
    /// brand-new entry could be processed through a provider nobody had
    /// checked. With a wrong seed the re-derived auto-accept key does not match
    /// the proof, and the mapping treats a verify failure as *permanent*: the
    /// valid proof is marked failed and dropped, so the sweep's enqueue gate
    /// never offers it again.
    ///
    /// So the fact of verification is returned rather than inferred. See
    /// [`Self::drain_auto_accepts_verified`], which takes it.
    pub async fn drain_pending_contact_crypto_verified_reporting<'c, C>(
        &self,
        crypto: &'c C,
        deadline: Option<std::time::Instant>,
    ) -> Result<(usize, ProviderBinding<'c, C>), PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        if self.drainable_contact_crypto_count().await == 0 {
            return Ok((
                0,
                ProviderBinding::not_established(crypto, self.core.wallet_id),
            ));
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
    /// The provider comes from `binding` rather than alongside it: a verdict
    /// about provider A cannot authorize a pass through provider B if there is
    /// no way to name a second provider. The check itself is still the gate —
    /// a binding that was never established, or was established for another
    /// wallet, is checked here before a single entry is touched. So the
    /// auto-accept pass cannot run through an unverified provider no matter
    /// how its caller is sequenced — which is the property the wrapper was
    /// silently relying on the drain to provide and, on the empty-queue path,
    /// not getting.
    ///
    /// There is deliberately **no** empty-queue early-out here. The queue this
    /// would probe is re-snapshotted inside `drain_auto_accepts_until` anyway,
    /// so a probe here would only re-open the same window: seeing it empty
    /// and skipping the check would
    /// leave the pass unverified for an entry enqueued a moment later. The
    /// check is cheap next to the risk, and it only runs at all once the
    /// wrapper has already seen work queued.
    ///
    /// `deadline` bounds the check it may have to run as well as the pass
    /// itself; `None` is unbounded — with the same limit the check carries,
    /// that a synchronously-blocking host resolver callback cannot be
    /// interrupted (see `establish_provider_binding`).
    ///
    /// # Errors
    ///
    /// Fails closed on every verification error, exactly as the drain does —
    /// including a check the provider did not answer inside `deadline`. The
    /// queue is untouched, so the next signer-present pass auto-accepts
    /// everything this one declined to guess at.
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
        if !binding.proves(&self.core.wallet_id) {
            self.establish_provider_binding(crypto, deadline).await?;
        }

        Ok(self
            .drain_auto_accepts_until(signer, crypto, deadline)
            .await)
    }

    /// The check itself, with the shared refusal log. Returns the binding so
    /// callers propagate evidence rather than re-deriving the conclusion.
    ///
    /// Bounded by the same `deadline` the pass it gates takes. The provider is
    /// the host's Keychain / Keystore, so the derivation is a round trip out of
    /// this process and can stall for as long as that host does — and the
    /// startup sequence's whole reason for handing a deadline down is that no
    /// Platform-wallet step may hold Core SPV past it. Unlike the drains, this
    /// one is safe to abandon mid-await rather than between units of work: it
    /// derives a public key and compares it, committing nothing on the way, so
    /// dropping the future strands no work and leaves the queue exactly as it
    /// found it. A deadline already spent refuses without consulting the
    /// provider at all.
    ///
    /// # What the deadline does not bound
    ///
    /// It bounds the *await*, not the host. The timer only fires while the
    /// wrapped future yields, and the production provider resolves the
    /// mnemonic by calling out through the host's resolver — Keychain on iOS,
    /// Keystore on Android — synchronously inside a single poll. A host
    /// callback that blocks there blocks the whole task, timer included, so
    /// the caller can be held past the budget this advertises. Bounding that
    /// too would need an interruptible resolver protocol, which the current
    /// pass-unretained handle cannot offer safely: detaching it to a worker
    /// would open a use-after-free window. Callers that must not be held at
    /// all should keep the check off their critical thread rather than trust
    /// the deadline alone.
    async fn establish_provider_binding<'c, C>(
        &self,
        crypto: &'c C,
        deadline: Option<std::time::Instant>,
    ) -> Result<ProviderBinding<'c, C>, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        let unanswered = || PlatformWalletError::SeedBindingUnanswered {
            wallet_id: hex::encode(self.core.wallet_id),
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
                wallet_id = %hex::encode(self.core.wallet_id),
                error = %e,
                "the contact-crypto provider was not shown to bind to this wallet's seed; \
                 skipping the drain rather than deriving contact addresses that could never \
                 be corrected"
            );
        })?;
        Ok(ProviderBinding::verified(crypto, self.core.wallet_id))
    }
}

impl PlatformWallet {
    /// Verify the signer behind `crypto` resolves the seed that owns this
    /// wallet. Wallet-level entry point for
    /// [`IdentityWallet::verify_seed_binds`].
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
    ///
    /// Both passes ride the same queue, so one emptiness check decides whether
    /// this wrapper does anything at all — but *not* whether the provider was
    /// checked. Each pass is separately gated, and the auto-accept pass is
    /// handed the binding the drain established rather than inheriting the
    /// assumption that it ran: the drain re-probes the queue and returns
    /// unverified when a concurrent drain emptied it first, and the auto-accept
    /// pass re-snapshots the queue at its own instant, so the two observations
    /// can disagree. [`DashPayView::drain_auto_accepts_verified`] runs the
    /// check itself in that case, so there is no path to an auto-accept
    /// through an unverified provider on any interleaving.
    ///
    /// Returns the combined completed count; `deadline` bounds both passes and
    /// the seed-binding check in front of each, `None` is unbounded. Errors
    /// exactly as the inner primitives do. The bound covers async waiting
    /// only: a host resolver callback that blocks synchronously within a
    /// single poll cannot be interrupted, so this can still be held past the
    /// budget by the Keychain / Keystore round trip behind the provider.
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
