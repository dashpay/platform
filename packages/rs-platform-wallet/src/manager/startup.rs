//! Ordered wallet bring-up: identity → contacts → contact accounts.

use std::time::{Duration, Instant};

use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;
use key_wallet::bip32::ExtendedPrivKey;

use crate::changeset::PlatformWalletPersistence;
use crate::error::PlatformWalletError;
use crate::manager::PlatformWalletManager;
use crate::wallet::identity::network::{ContactCryptoProvider, IdentityDiscoveryOptions};
use crate::wallet::platform_wallet::WalletId;

/// Whole-sequence budget when the caller does not name one.
///
/// Core sync is the wallet's primary function and Platform is not: a Platform
/// outage must never be able to leave the user without a balance. Twenty
/// seconds is roughly the window in which a cold quorum endpoint either
/// answers or has already failed.
pub const DEFAULT_STARTUP_BUDGET: Duration = Duration::from_secs(20);

/// Backoff between discovery attempts when Platform could not be reached.
const DISCOVERY_BACKOFF: [Duration; 2] = [Duration::from_secs(3), Duration::from_secs(8)];

/// Run `future` with whatever is left of the budget, or not at all.
async fn within_budget<F: std::future::Future>(deadline: Instant, future: F) -> Option<F::Output> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return None;
    }
    tokio::time::timeout(remaining, future).await.ok()
}

/// Produces the master xpriv an identity scan needs, on demand.
///
/// **Lazy is the point.** Which branches scan is this module's decision — a
/// wallet with an identity on file does not — and a caller that resolves up
/// front has to predict that decision to avoid paying for it. On iOS resolving
/// means a Keychain round trip, at worst behind a biometric prompt, so a warm
/// launch would pay for a key it never uses, and pay outside the budget it is
/// about to be measured against. Handing the sequence a closure instead keeps
/// the rule in one crate: the FFI marshals, the JNI bridge inherits the
/// behaviour rather than reimplementing it, and a future change to when a scan
/// happens cannot silently starve one of them of key material.
pub type ScanKeyResolver<'a> =
    &'a (dyn Fn() -> Result<ExtendedPrivKey, ScanKeyError> + Send + Sync);

/// Why a [`ScanKeyResolver`] could not produce a key — and, the part that
/// matters, whether asking again could ever change the answer.
#[derive(Debug)]
pub enum ScanKeyError {
    /// The key exists but could not be read right now — a locked device, a
    /// denied Keychain read, a resolver that was not ready yet. Reported as
    /// retryable, and the next launch may well succeed.
    Unavailable(String),
    /// The key material itself is wrong: a mnemonic that is not valid BIP-39,
    /// bytes that are not UTF-8, a master key that cannot be built from the
    /// seed. Reported as terminal — no number of retries edits what is stored.
    Invalid(String),
}

impl std::fmt::Display for ScanKeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(detail) => write!(f, "scan key unavailable: {detail}"),
            Self::Invalid(detail) => write!(f, "scan key invalid: {detail}"),
        }
    }
}

/// Owns a resolved master xpriv whose secret key zeroizes on drop.
struct ScanKeyGuard(ExtendedPrivKey);

impl std::ops::Deref for ScanKeyGuard {
    type Target = ExtendedPrivKey;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// Knobs for [`PlatformWalletManager::start_wallet_subsystems`].
#[derive(Debug, Clone, Copy)]
pub struct WalletStartupOptions {
    /// Ceiling for the whole sequence. Expiry is reported, never an error.
    pub budget: Duration,
    /// Gap limit for identity discovery; `None` uses the crate default.
    pub gap_limit: Option<u32>,
}

impl Default for WalletStartupOptions {
    fn default() -> Self {
        Self {
            budget: DEFAULT_STARTUP_BUDGET,
            gap_limit: None,
        }
    }
}

/// Why a bring-up stopped where it did.
///
/// Every variant is a normal return. Budget exhaustion and an unreachable
/// Platform are outcomes the caller acts on, not errors to unwind — Core sync
/// is the wallet's primary function and must never be held hostage to
/// Platform being slow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalletStartupStatus {
    /// Identity resolved, the sync pass ran, and no contact-account builds are
    /// left queued. Everything a contact payment needs is in place.
    Ready,
    /// Platform answered that this seed owns no identity. Terminal, and not a
    /// failure: there is nothing to sync and nothing to drain.
    NoIdentity,
    /// The scan never reached Platform within the budget. The wallet may well
    /// own an identity; we do not know yet, and asking again may answer it.
    PartialNoIdentity,
    /// Discovery failed locally — a wallet-manager or persistence error, not a
    /// reachability problem. Like [`Self::PartialNoIdentity`] the identity
    /// question is unanswered, but unlike it another scan will not answer it:
    /// the same local fault is still there. Terminal for this launch.
    DiscoveryFailed,
    /// Identity resolved and synced, but contact-account builds are still
    /// queued. The budget may have run out, the drain may have failed on some
    /// entries, or no contact-crypto provider was supplied — the count is what
    /// is certain, not the reason. Either way those contacts' payments wait on
    /// the DIP-15 rescan.
    PartialAccountsPending,
    /// The contact-crypto provider does not resolve the seed that owns this
    /// wallet, so the drain was skipped without deriving anything.
    ///
    /// Not a slow-Platform outcome like the other partials — it says the host
    /// handed this call a signer for a different wallet, and the only safe
    /// response was to do nothing. Deriving anyway would write contact
    /// receiving xpubs from the wrong seed, and because
    /// `register_contact_account` keys its existence check on the contact pair
    /// rather than on the xpub, those wrong addresses would be written once
    /// and never revisited by a later correct-seed pass. The wallet would then
    /// watch addresses nobody pays to, with no symptom but payments that never
    /// arrive.
    SeedBindingUnverified,
    /// An identity is known and every later step ran, but the wallet's
    /// gap-limit identity scan is still on record as having left indices
    /// unanswered — the rescan this launch forced did not close the gap.
    ///
    /// The distinction from [`Self::Ready`] is the whole point: an identity
    /// hiding at an unanswered index is invisible to everything that consults
    /// local state, so calling this launch `Ready` promises an identity set
    /// that was never established. The lost-second-identity shape recurs one
    /// level up: the wallet has *an* identity, so the warm-launch shortcut
    /// and every tally signal read clean while a second identity stays lost.
    IdentityScanIncomplete,
}

impl WalletStartupStatus {
    /// Whether another discovery scan could change the answer.
    ///
    /// True for [`Self::PartialNoIdentity`] (Platform was never reached) and
    /// [`Self::IdentityScanIncomplete`] (it was reached, but some indices were
    /// not). The rest are terminal for different reasons — absence was proven,
    /// the failure is local and will still be there next time, or the scan
    /// answered everything it probed.
    ///
    /// The distinction matters: if "no identity exists" and "we never got
    /// through" both arrived as an empty success, clients would either retry a
    /// proven-empty scan forever or cache a network failure as fact.
    pub fn discovery_worth_retrying(self) -> bool {
        matches!(self, Self::PartialNoIdentity | Self::IdentityScanIncomplete)
    }

    /// Whether the identity question has an answer.
    pub fn identity_is_settled(self) -> bool {
        !matches!(self, Self::PartialNoIdentity | Self::DiscoveryFailed)
    }
}

/// What a bring-up did, for the client to log and act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalletStartupOutcome {
    pub status: WalletStartupStatus,
    /// The wallet's identity, when one is known by the time this returns.
    pub identity_id: Option<Identifier>,
    /// Discovery scans performed. `0` when a local identity was already known
    /// and no network scan was needed.
    pub discovery_attempts: u32,
    /// Whether the inline DashPay sync pass ran **to completion**. `false`
    /// when it was skipped, failed, ran out of budget, or came back degraded —
    /// a pass that could not read some identities' contact documents leaves
    /// their account builds unenqueued, so it is not a pass the caller may
    /// rely on.
    pub dashpay_sync_ran: bool,
    /// The contact-account drain was skipped because the supplied
    /// contact-crypto provider does not resolve this wallet's seed. Nothing
    /// was derived and nothing was written; the queue is intact.
    pub seed_binding_unverified: bool,
    /// The wallet's gap-limit identity scan is on record as having left
    /// indices unanswered, and this launch's scan did not close the gap. The
    /// identities reported here are real; they may not be all of them.
    pub identity_scan_incomplete: bool,
    /// Contact-crypto entries completed by the drain.
    pub contact_accounts_drained: usize,
    /// Contact-account builds still queued when this returned.
    pub contact_accounts_pending: usize,
    pub elapsed: Duration,
}

/// Running state of one bring-up, and the verdict it produces.
#[derive(Debug, Default)]
pub(crate) struct StartupTally {
    /// Identity known locally or found by a scan.
    pub identity_id: Option<Identifier>,
    /// Platform definitively answered "this seed owns no identity".
    pub proven_no_identity: bool,
    /// The budget ran out while discovery was still unreachable.
    pub discovery_unreachable: bool,
    /// Discovery hit a local fault (wallet manager, persistence) rather than a
    /// reachability problem. Tracked apart from `discovery_unreachable`
    /// because retrying cannot clear it.
    pub discovery_failed_locally: bool,
    pub discovery_attempts: u32,
    pub dashpay_sync_ran: bool,
    /// The drain was skipped because the contact-crypto provider could not be
    /// shown to resolve this wallet's seed.
    pub seed_binding_unverified: bool,
    /// The recorded identity-scan verdict still says indices were left
    /// unanswered once discovery was done for this launch. Independent of
    /// `identity_id`: the gap is about the identities that were NOT found.
    pub identity_scan_incomplete: bool,
    pub contact_accounts_drained: usize,
    pub contact_accounts_pending: usize,
}

impl StartupTally {
    pub(crate) fn record_local_identity(&mut self, identity_id: Identifier) {
        self.identity_id = Some(identity_id);
    }

    pub(crate) fn record_discovered(&mut self, identity_id: Identifier) {
        self.identity_id = Some(identity_id);
        self.discovery_attempts += 1;
    }

    pub(crate) fn record_proven_absent(&mut self) {
        self.proven_no_identity = true;
        self.discovery_attempts += 1;
    }

    pub(crate) fn record_unreachable(&mut self) {
        self.discovery_attempts += 1;
    }

    pub(crate) fn record_discovery_gave_up(&mut self) {
        self.discovery_unreachable = true;
    }

    pub(crate) fn record_discovery_failed_locally(&mut self) {
        self.discovery_failed_locally = true;
    }

    pub(crate) fn has_identity(&self) -> bool {
        self.identity_id.is_some()
    }

    pub(crate) fn record_sync_ran(&mut self) {
        self.dashpay_sync_ran = true;
    }

    /// The seed behind the contact-crypto provider could not be shown to own
    /// this wallet, so the drain never ran.
    pub(crate) fn record_seed_binding_unverified(&mut self) {
        self.seed_binding_unverified = true;
    }

    /// Discovery is done for this launch and the recorded scan verdict still
    /// says indices went unanswered.
    pub(crate) fn record_identity_scan_incomplete(&mut self) {
        self.identity_scan_incomplete = true;
    }

    pub(crate) fn record_drain(&mut self, drained: usize, pending: usize) {
        self.contact_accounts_drained = drained;
        self.contact_accounts_pending = pending;
    }

    pub(crate) fn status(&self) -> WalletStartupStatus {
        if self.discovery_failed_locally && self.identity_id.is_none() {
            return WalletStartupStatus::DiscoveryFailed;
        }
        if self.discovery_unreachable && self.identity_id.is_none() {
            return WalletStartupStatus::PartialNoIdentity;
        }
        if self.proven_no_identity && self.identity_id.is_none() {
            return WalletStartupStatus::NoIdentity;
        }
        if self.seed_binding_unverified {
            return WalletStartupStatus::SeedBindingUnverified;
        }
        if self.contact_accounts_pending > 0 {
            return WalletStartupStatus::PartialAccountsPending;
        }
        if !self.dashpay_sync_ran {
            return WalletStartupStatus::PartialAccountsPending;
        }
        if self.identity_scan_incomplete {
            return WalletStartupStatus::IdentityScanIncomplete;
        }
        WalletStartupStatus::Ready
    }

    pub(crate) fn into_outcome(self, elapsed: Duration) -> WalletStartupOutcome {
        WalletStartupOutcome {
            status: self.status(),
            identity_id: self.identity_id,
            discovery_attempts: self.discovery_attempts,
            dashpay_sync_ran: self.dashpay_sync_ran,
            seed_binding_unverified: self.seed_binding_unverified,
            identity_scan_incomplete: self.identity_scan_incomplete,
            contact_accounts_drained: self.contact_accounts_drained,
            contact_accounts_pending: self.contact_accounts_pending,
            elapsed,
        }
    }
}

impl<P: PlatformWalletPersistence + Send + Sync + 'static> PlatformWalletManager<P> {
    /// Bring one wallet's DashPay state up in dependency order, so the caller
    /// can start Core SPV against a complete contact-address set.
    ///
    /// Runs identity discovery (only when no identity is known locally), then
    /// one DashPay sync pass, then the signer-present drain that turns queued
    /// contact-crypto into real accounts. See the module docs for why the
    /// drain is not optional.
    ///
    /// # Errors
    ///
    /// Two, both about the request rather than its execution:
    /// [`PlatformWalletError::WalletNotFound`] for an unknown `wallet_id`, and
    /// [`PlatformWalletError::InvalidParameter`] for a budget whose deadline
    /// would not be representable.
    ///
    /// Everything about the run itself — an unreachable Platform, a failed
    /// sync pass, a drain that did not finish inside the budget — is reported
    /// in [`WalletStartupOutcome`], so a client can start Core SPV regardless
    /// and let the DIP-15 rescan repair whatever is missing. Failing loudly
    /// there would trade a data gap for a wallet with no balance, which is the
    /// worse of the two.
    ///
    /// # Key material
    ///
    /// `scan_key` and `contact_crypto` are borrowed for this call only and must
    /// not be retained by the caller afterwards. `scan_key` is invoked at most
    /// once, and only on the branch that actually scans — see
    /// [`ScanKeyResolver`] for why the caller must not resolve it up front.
    /// `identity_signer` is `None` to skip the DIP-15 auto-accept pass.
    ///
    /// The resolved key never outlives this call: it is erased before
    /// discovery returns.
    pub async fn start_wallet_subsystems<C, S>(
        &self,
        wallet_id: &WalletId,
        scan_key: Option<ScanKeyResolver<'_>>,
        contact_crypto: Option<&C>,
        identity_signer: Option<&S>,
        opts: WalletStartupOptions,
    ) -> Result<WalletStartupOutcome, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let started = Instant::now();
        let deadline = started.checked_add(opts.budget).ok_or_else(|| {
            PlatformWalletError::InvalidParameter(format!(
                "startup budget {:?} exceeds the supported duration range",
                opts.budget
            ))
        })?;
        let mut tally = StartupTally::default();

        let wallet = self
            .get_wallet(wallet_id)
            .await
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(wallet_id)))?;
        let identity_wallet = wallet.identity();

        // 1. Local identities first. A warm launch must not pay for a network
        //    scan it does not need — unless the scan that produced those
        //    identities is on record as having left indices unanswered, in
        //    which case "we already have one" is not evidence that we have
        //    them all. Without that exception a wallet whose second identity
        //    was hidden by a failed probe stays that way for the life of the
        //    installation, because this shortcut is the only thing that would
        //    look again.
        //
        //    Only a recorded incomplete scan re-opens the question. An absent
        //    verdict keeps the shortcut, so hosts that do not persist it are
        //    exactly where they were rather than paying for a scan every
        //    launch.
        let scan_incomplete = self.identity_scan_is_incomplete(wallet_id).await;
        match self.local_identity_id(wallet_id).await {
            Some(known) if !scan_incomplete => tally.record_local_identity(known),
            Some(known) => {
                tracing::info!(
                    wallet_id = %hex::encode(wallet_id),
                    "startup: the last identity scan left indices unanswered; rescanning \
                     rather than trusting the identities already on file"
                );
                tally.record_local_identity(known);
                self.discover_identity_with_backoff(
                    wallet_id,
                    identity_wallet,
                    scan_key,
                    opts.gap_limit,
                    deadline,
                    &mut tally,
                )
                .await;
            }
            None => {
                self.discover_identity_with_backoff(
                    wallet_id,
                    identity_wallet,
                    scan_key,
                    opts.gap_limit,
                    deadline,
                    &mut tally,
                )
                .await;
            }
        }

        // Discovery is done for this launch; re-read the verdict it leaves
        // behind. Re-reading rather than inferring from the branch above is
        // what makes this correct in every ending: a rescan that closed the
        // gap publishes a complete verdict and this reads `false`, a rescan
        // that could not publishes (or leaves) an incomplete one, and a fresh
        // scan that came back partial without ever having a prior verdict is
        // caught too — it is the same defect, reached from the other side.
        //
        // Without this the tally has no way to express "an identity is known
        // and the set it belongs to is not", so a launch whose rescan was
        // unreachable arrived at `Ready`: the guard in `status()` requires
        // `identity_id.is_none()` before a discovery signal may decide the
        // verdict, and here an identity IS on file.
        if self.identity_scan_is_incomplete(wallet_id).await {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                "startup: the identity scan is still on record as incomplete; this launch \
                 cannot report a settled identity set"
            );
            tally.record_identity_scan_incomplete();
        }

        if !tally.has_identity() {
            return Ok(tally.into_outcome(started.elapsed()));
        }

        match within_budget(
            deadline,
            identity_wallet.dashpay().sync_contact_requests_reporting(),
        )
        .await
        {
            Some(Ok(report)) if report.is_complete() => {
                tally.record_sync_ran();
                tracing::debug!(
                    wallet_id = %hex::encode(wallet_id),
                    requests = report.requests.len(),
                    identities = report.identities_attempted,
                    "startup: contact-request pass complete"
                );
            }
            // Reached Platform for some identities and not others (or for none
            // at all), or reached them all and could not write what came back.
            // The requests it did fetch AND persist are real, but the
            // identities it missed have contact requests nobody has looked at,
            // whose account builds were therefore never enqueued — so the
            // queue being empty below proves nothing. Not recording the pass
            // keeps `status()` off `Ready`, which is the promise that every
            // contact's DIP-15 addresses exist before Core SPV starts.
            //
            // The failures retry themselves whichever door they came through:
            // a fetch that errored and an ingest that could not persist BOTH
            // leave that direction's high-water cursor unadvanced, so the next
            // sweep re-requests exactly the range this pass missed.
            Some(Ok(report)) => {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    requests = report.requests.len(),
                    identities = report.identities_attempted,
                    failed = report.failed_identities.len(),
                    degraded = report.degraded_identities.len(),
                    unpersisted = report.unpersisted_identities.len(),
                    "startup: contact-request pass was degraded; not recording it as a \
                     completed sync"
                );
            }
            Some(Err(e)) => {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    error = %e,
                    "startup: contact-request pass failed; continuing to the drain"
                );
            }
            None => {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    "startup: budget spent before the contact-request pass finished"
                );
            }
        }

        let drained = match contact_crypto {
            Some(contact_crypto) => match wallet
                .drain_pending_contact_crypto_verified(
                    contact_crypto,
                    identity_signer,
                    Some(deadline),
                )
                .await
            {
                Ok(drained) => drained,
                Err(e) => {
                    tally.record_seed_binding_unverified();
                    tracing::error!(
                        wallet_id = %hex::encode(wallet_id),
                        error = %e,
                        "startup: the contact-crypto drain was refused; the supplied provider \
                         does not bind to this wallet's seed"
                    );
                    0
                }
            },
            None => {
                tracing::info!(
                    wallet_id = %hex::encode(wallet_id),
                    "startup: no contact-crypto provider; skipping the drain"
                );
                0
            }
        };
        let pending = identity_wallet
            .dashpay()
            .pending_contact_crypto_count()
            .await;
        tally.record_drain(drained, pending);

        if pending > 0 {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                pending,
                "startup: contact-account builds still queued; the DIP-15 rescan will backfill"
            );
        }

        if drained > 0 {
            match within_budget(
                deadline,
                identity_wallet.dashpay().reconcile_dashpay_rescan(),
            )
            .await
            {
                Some(Ok(_)) => {}
                Some(Err(e)) => {
                    tracing::warn!(
                        wallet_id = %hex::encode(wallet_id),
                        error = %e,
                        "startup: post-drain DashPay rescan sweep failed"
                    );
                }
                None => {
                    tracing::warn!(
                        wallet_id = %hex::encode(wallet_id),
                        "startup: budget spent before the post-drain DashPay rescan sweep; \
                         the first sweep after SPV starts will backfill the drained contacts"
                    );
                }
            }
        }

        Ok(tally.into_outcome(started.elapsed()))
    }

    /// Whether this wallet's last gap-limit scan is on record as having left
    /// indices unanswered.
    async fn identity_scan_is_incomplete(&self, wallet_id: &WalletId) -> bool {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(wallet_id)
            .is_some_and(|info| info.identity_manager.identity_scan_is_incomplete(wallet_id))
    }

    async fn local_identity_id(&self, wallet_id: &WalletId) -> Option<Identifier> {
        let wm = self.wallet_manager.read().await;
        let info = wm.get_wallet_info(wallet_id)?;
        info.identity_manager
            .wallet_identity_ids(wallet_id)
            .into_iter()
            .next()
    }

    /// Scan for an identity, retrying only while Platform stays unreachable.
    async fn discover_identity_with_backoff(
        &self,
        wallet_id: &WalletId,
        identity_wallet: &crate::wallet::identity::IdentityWallet,
        scan_key: Option<ScanKeyResolver<'_>>,
        gap_limit: Option<u32>,
        deadline: Instant,
        tally: &mut StartupTally,
    ) {
        let master = match scan_key {
            None => None,
            Some(resolve) => match resolve() {
                Ok(master) => Some(ScanKeyGuard(master)),
                Err(e @ ScanKeyError::Unavailable(_)) => {
                    tracing::warn!(
                        error = %e,
                        "startup: scan key unavailable; deferring discovery to a later start"
                    );
                    tally.record_unreachable();
                    tally.record_discovery_gave_up();
                    return;
                }
                Err(e @ ScanKeyError::Invalid(_)) => {
                    tracing::warn!(
                        error = %e,
                        "startup: scan key material is not usable; no later scan can fix it"
                    );
                    tally.record_discovery_failed_locally();
                    return;
                }
            },
        };

        let opts = IdentityDiscoveryOptions {
            start_index: Some(0),
            gap_limit: gap_limit.unwrap_or(IdentityDiscoveryOptions::default().gap_limit),
        };

        for (attempt, backoff) in DISCOVERY_BACKOFF.iter().map(Some).chain([None]).enumerate() {
            let attempt_future = async {
                match master.as_ref() {
                    Some(master) => {
                        identity_wallet
                            .discover_from_master_until(opts, master, Some(deadline))
                            .await
                    }
                    None => identity_wallet.discover_until(opts, Some(deadline)).await,
                }
            };
            let Some(result) = within_budget(deadline, attempt_future).await else {
                // Dropped mid-await, so the scan recorded no verdict of its
                // own. Record one here: an abandoned scan probed an unknown
                // prefix of the index space and answered the rest of it not at
                // all, which is exactly the state a later launch must not
                // mistake for a settled identity set. Without this the
                // budget-expiry path hides a second identity in its own right
                // — it consults local state, finds the sighting that was
                // persisted before cancellation, and records a warm launch.
                self.record_identity_scan_cut_off(wallet_id).await;
                if let Some(known) = self.local_identity_id(wallet_id).await {
                    tally.record_local_identity(known);
                    return;
                }
                break;
            };

            match result {
                Ok(found) => {
                    let identity = match found.first() {
                        Some(identity) => Some(identity.id()),
                        None => self.local_identity_id(wallet_id).await,
                    };
                    let Some(identity) = identity else {
                        tally.record_proven_absent();
                        return;
                    };
                    tally.record_discovered(identity);
                    if !self.identity_scan_is_incomplete(wallet_id).await {
                        return;
                    }
                    if backoff.is_none() {
                        tracing::warn!(
                            "startup: identity discovery still has unanswered indices after \
                             every attempt; the recorded verdict will force a rescan"
                        );
                        return;
                    }
                    tracing::info!(
                        attempt = attempt + 1,
                        "startup: identity discovery left indices unanswered; rescanning"
                    );
                }
                Err(PlatformWalletError::IdentityDiscoveryIncomplete { .. }) => {
                    tally.record_unreachable();
                }
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        "startup: identity discovery failed for a non-network reason"
                    );
                    tally.record_discovery_failed_locally();
                    if let Some(known) = self.local_identity_id(wallet_id).await {
                        tally.record_local_identity(known);
                    }
                    return;
                }
            }

            let Some(backoff) = backoff else { break };
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            tracing::info!(
                attempt = attempt + 1,
                "startup: identity discovery could not reach Platform; retrying"
            );
            tokio::time::sleep((*backoff).min(remaining)).await;
        }

        if !tally.has_identity() {
            tally.record_discovery_gave_up();
        }
    }

    /// Record that a scan was abandoned before it could answer every index.
    async fn record_identity_scan_cut_off(&self, wallet_id: &WalletId) {
        let recorded = {
            let mut wm = self.wallet_manager.write().await;
            match wm.get_wallet_info_mut(wallet_id) {
                Some(info) => info.identity_manager.record_identity_scan(
                    *wallet_id,
                    crate::changeset::IdentityScanStateEntry::incomplete(0, 0, Vec::new()),
                ),
                None => return,
            }
        };
        let changeset = crate::changeset::PlatformWalletChangeSet {
            identity_scan_state: Some(recorded),
            ..Default::default()
        };
        // Single attempt, not retried — the outcome is logged and swallowed
        // either way: an abandoned scan must not turn a shutdown into an error.
        if let Err(e) = self.persister.store(*wallet_id, changeset) {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                transient = e.is_transient(),
                error = %e,
                "abandoned scan's verdict could not be persisted; the next launch will take \
                 the warm shortcut over an identity set nothing proved complete"
            );
        }
    }
}

#[cfg(test)]
mod tests;
