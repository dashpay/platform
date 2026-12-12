//! Ordered wallet bring-up: identity discovery -> DashPay contact sync ->
//! signer-present contact-account drain.
//!
//! Running this sequence before Core SPV starts ensures DIP-15 contact payment
//! addresses exist before compact-filter scanning passes their funding height.
//! Key material is per-call and never resident (`ScanKeyResolver` is invoked
//! lazily only when a scan actually runs, and resolved seeds are zeroized on drop).

use std::fmt;
use std::future::Future;
use std::time::{Duration, Instant};

use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;
use zeroize::Zeroizing;

use crate::changeset::{IdentityScanStateEntry, PlatformWalletPersistence};
use crate::error::PlatformWalletError;
use crate::manager::PlatformWalletManager;
use crate::wallet::identity::network::{ContactCryptoProvider, IdentityDiscoveryOptions};
use crate::wallet::identity::IdentityWallet;
use crate::wallet::platform_wallet::WalletId;

/// Default whole-sequence budget when the caller does not specify one.
pub const DEFAULT_STARTUP_BUDGET: Duration = Duration::from_secs(20);

/// Backoff between discovery attempts when Platform could not be reached.
const DISCOVERY_BACKOFF: [Duration; 2] = [Duration::from_secs(3), Duration::from_secs(8)];

/// Run an abandonable future within the remaining budget before `deadline`.
/// Only for steps safe to drop mid-await (steps that commit per-entry side
/// effects take `deadline` directly via `_until` methods instead).
async fn within_budget<F: Future>(deadline: Instant, future: F) -> Option<F::Output> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return None;
    }
    tokio::time::timeout(remaining, future).await.ok()
}

/// Lazily produces the 64-byte BIP-39 seed for an identity scan on demand.
/// Invoked only when discovery actually runs; `None` means resident keys.
pub type ScanKeyResolver<'a> =
    &'a (dyn Fn() -> Result<Zeroizing<[u8; 64]>, ScanKeyError> + Send + Sync);

/// Why a [`ScanKeyResolver`] could not produce a seed.
#[derive(Debug)]
pub enum ScanKeyError {
    /// Retryable (e.g. locked device, denied Keychain read).
    Unavailable(String),
    /// Terminal (invalid mnemonic / malformed key material).
    Invalid(String),
}

impl fmt::Display for ScanKeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(detail) => write!(f, "scan key unavailable: {detail}"),
            Self::Invalid(detail) => write!(f, "scan key invalid: {detail}"),
        }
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

/// Terminal or partial status of [`PlatformWalletManager::start_wallet_subsystems`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalletStartupStatus {
    /// Identity resolved, contact sync completed, and no contact-account builds queued.
    Ready,
    /// Platform proved this seed owns no identity (terminal).
    NoIdentity,
    /// Scan never reached Platform within budget (retryable).
    PartialNoIdentity,
    /// Discovery failed locally (wallet-manager / persistence / invalid key; terminal).
    DiscoveryFailed,
    /// Identity resolved, but contact sync was incomplete or account builds remain queued.
    PartialAccountsPending,
    /// Supplied contact-crypto provider does not bind to this wallet's seed; drain skipped.
    SeedBindingUnverified,
    /// Identity known and contacts drained, but the recorded identity scan still has
    /// unanswered indices (retryable on next launch).
    IdentityScanIncomplete,
}

impl WalletStartupStatus {
    /// Whether another discovery scan could change the answer.
    pub fn discovery_worth_retrying(self) -> bool {
        matches!(self, Self::PartialNoIdentity | Self::IdentityScanIncomplete)
    }

    /// Whether the identity question has an answer (even if partial).
    pub fn identity_is_settled(self) -> bool {
        !matches!(self, Self::PartialNoIdentity | Self::DiscoveryFailed)
    }
}

/// Result summary of [`PlatformWalletManager::start_wallet_subsystems`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalletStartupOutcome {
    pub status: WalletStartupStatus,
    pub identity_id: Option<Identifier>,
    pub discovery_attempts: u32,
    pub dashpay_sync_ran: bool,
    pub seed_binding_unverified: bool,
    pub identity_scan_incomplete: bool,
    pub contact_accounts_drained: usize,
    pub contact_accounts_pending: usize,
    pub elapsed: Duration,
}

/// Pure running state and verdict classifier for one bring-up run.
#[derive(Debug, Default)]
pub(crate) struct StartupTally {
    pub identity_id: Option<Identifier>,
    pub proven_no_identity: bool,
    pub discovery_unreachable: bool,
    pub discovery_failed_locally: bool,
    pub discovery_attempts: u32,
    pub dashpay_sync_ran: bool,
    pub seed_binding_unverified: bool,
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

    pub(crate) fn record_seed_binding_unverified(&mut self) {
        self.seed_binding_unverified = true;
    }

    pub(crate) fn record_identity_scan_incomplete(&mut self) {
        self.identity_scan_incomplete = true;
    }

    pub(crate) fn record_drain(&mut self, drained: usize, pending: usize) {
        self.contact_accounts_drained = drained;
        self.contact_accounts_pending = pending;
    }

    /// Classify the run. Precedence: unresolved discovery faults/absence ->
    /// unverified seed binding -> pending/unsynced contacts -> incomplete scan -> Ready.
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
        if self.contact_accounts_pending > 0 || !self.dashpay_sync_ran {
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
    /// Bring one wallet's DashPay state up in dependency order:
    /// identity discovery (skipped on warm launch unless prior scan was incomplete)
    /// -> one DashPay contact-request sync pass -> signer-present contact-crypto
    /// drain -> post-drain DashPay rescan reconciliation.
    ///
    /// Returns `Err` only for request validation (`WalletNotFound` or invalid
    /// budget overflow); execution outcomes are reported in [`WalletStartupOutcome`].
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

        // 1. Local identities first; rescan if missing or prior scan left gaps.
        let scan_incomplete = self.identity_scan_is_incomplete(wallet_id).await;
        match self.local_identity_id(wallet_id).await {
            Some(known) if !scan_incomplete => tally.record_local_identity(known),
            Some(known) => {
                tracing::info!(
                    wallet_id = %hex::encode(wallet_id),
                    "startup: last identity scan left indices unanswered; rescanning"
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

        if self.identity_scan_is_incomplete(wallet_id).await {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                "startup: identity scan still incomplete; cannot report a settled identity set"
            );
            tally.record_identity_scan_incomplete();
        }

        if !tally.has_identity() {
            return Ok(tally.into_outcome(started.elapsed()));
        }

        // 2. Contact-request pass so deferred contact-account builds exist to drain.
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
            Some(Ok(report)) => {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    requests = report.requests.len(),
                    identities = report.identities_attempted,
                    failed = report.failed_identities.len(),
                    degraded = report.degraded_identities.len(),
                    unpersisted = report.unpersisted_identities.len(),
                    "startup: contact-request pass was degraded; not marking sync complete"
                );
            }
            Some(Err(e)) => {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    error = %e,
                    "startup: contact-request pass failed; continuing to drain"
                );
            }
            None => {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    "startup: budget spent before contact-request pass finished"
                );
            }
        }

        // 3. Signer-present drain (internally deadline-bounded & seed-binding verified).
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
                        "startup: contact-crypto drain refused (provider seed binding unverified)"
                    );
                    0
                }
            },
            None => {
                tracing::info!(
                    wallet_id = %hex::encode(wallet_id),
                    "startup: no contact-crypto provider; skipping drain"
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
                "startup: contact-account builds still queued; DIP-15 rescan will backfill"
            );
        }

        // 4. Mark freshly drained receival accounts covered while synced_height == 0.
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
                        "startup: budget spent before post-drain DashPay rescan sweep"
                    );
                }
            }
        }

        Ok(tally.into_outcome(started.elapsed()))
    }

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

    async fn discover_identity_with_backoff(
        &self,
        wallet_id: &WalletId,
        identity_wallet: &IdentityWallet,
        scan_key: Option<ScanKeyResolver<'_>>,
        gap_limit: Option<u32>,
        deadline: Instant,
        tally: &mut StartupTally,
    ) {
        let seed = match scan_key {
            None => None,
            Some(resolve) => match resolve() {
                Ok(seed) => Some(seed),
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
                        "startup: scan key material invalid; no later scan can fix it"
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
                match seed.as_ref() {
                    Some(seed) => {
                        identity_wallet
                            .discover_from_seed_until(opts, seed, Some(deadline))
                            .await
                    }
                    None => identity_wallet.discover_until(opts, Some(deadline)).await,
                }
            };
            let Some(result) = within_budget(deadline, attempt_future).await else {
                self.record_identity_scan_cut_off(identity_wallet).await;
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
                             every attempt"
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

    async fn record_identity_scan_cut_off(&self, identity_wallet: &IdentityWallet) {
        identity_wallet
            .publish_scan_verdict(IdentityScanStateEntry::incomplete(0, 0, Vec::new()))
            .await;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use dpp::address_funds::AddressWitness;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::Identity;
    use dpp::platform_value::BinaryData;
    use dpp::ProtocolError;
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::test_utils::TestWalletContext;
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
    use key_wallet::Network;

    use super::*;
    use crate::changeset::{
        upsert_pending_contact_crypto, ClientStartState, ClientWalletStartState,
        IdentityManagerStartState, PendingContactCrypto, PendingContactCryptoKey,
        PendingContactCryptoKind, PendingContactCryptoOp, PersistenceCapabilities,
    };
    use crate::events::PlatformEventHandler;
    use crate::test_support::doubles::{mock_testnet_sdk, NoopEventHandler};
    use crate::test_support::persisters::RecordingPersister;
    use crate::test_support::{test_platform_wallet_manager_with, NoopTestPersister};
    use crate::util::lock_unpoisoned;
    use crate::wallet::identity::network::SeedCryptoProvider;
    use crate::wallet::identity::ContactRequest;
    use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};

    const OWNING_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";
    const FOREIGN_MNEMONIC: &str =
        "legal winner thank year wave sausage worth useful legal winner thank yellow";

    #[derive(Debug)]
    struct UnusedSigner;

    #[async_trait]
    impl Signer<IdentityPublicKey> for UnusedSigner {
        async fn sign(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            unreachable!("the auto-accept pass is never reached with a None signer")
        }

        async fn sign_create_witness(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            unreachable!("the auto-accept pass is never reached with a None signer")
        }

        fn can_sign_with(&self, _key: &IdentityPublicKey) -> bool {
            false
        }
    }

    fn identity() -> Identifier {
        Identifier::from([7u8; 32])
    }

    fn seed_for(phrase: &str) -> Zeroizing<[u8; 64]> {
        Mnemonic::from_phrase(phrase)
            .expect("valid test mnemonic")
            .to_seed("")
    }

    fn test_identity(id_byte: u8) -> Identity {
        Identity::V0(IdentityV0 {
            id: Identifier::from([id_byte; 32]),
            public_keys: BTreeMap::new(),
            balance: 0,
            revision: 0,
        })
    }

    async fn manager_with_queued_contact_crypto(
    ) -> (Arc<PlatformWalletManager<NoopTestPersister>>, WalletId) {
        manager_with_queued_contact_crypto_on(Arc::new(NoopTestPersister)).await
    }

    async fn manager_with_queued_contact_crypto_on<P>(
        backend: Arc<P>,
    ) -> (Arc<PlatformWalletManager<P>>, WalletId)
    where
        P: PlatformWalletPersistence + 'static,
    {
        let (manager, wallet_id) = test_platform_wallet_manager_with(backend).await;
        let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));

        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
        info.identity_manager
            .add_identity(test_identity(1), 0, wallet_id, &persister)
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

        (manager, wallet_id)
    }

    async fn receiving_account_count(
        manager: &PlatformWalletManager<NoopTestPersister>,
        wallet_id: &WalletId,
    ) -> usize {
        manager
            .wallet_manager
            .read()
            .await
            .get_wallet_info(wallet_id)
            .map(|info| info.core_wallet.accounts.dashpay_receival_accounts.len())
            .unwrap_or(0)
    }

    async fn drainable(
        manager: &PlatformWalletManager<NoopTestPersister>,
        wallet_id: &WalletId,
    ) -> usize {
        manager
            .get_wallet(wallet_id)
            .await
            .expect("wallet")
            .identity()
            .dashpay()
            .drainable_contact_crypto_count()
            .await
    }

    async fn establish_queued_contact<P>(manager: &PlatformWalletManager<P>, wallet_id: WalletId)
    where
        P: PlatformWalletPersistence + 'static,
    {
        let owner = Identifier::from([1u8; 32]);
        let contact = Identifier::from([2u8; 32]);
        let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
        let mut wm = manager.wallet_manager.write().await;
        let managed = wm
            .get_wallet_info_mut(&wallet_id)
            .expect("wallet info")
            .identity_manager
            .managed_identity_mut(&owner)
            .expect("managed identity");
        managed
            .add_sent_contact_request(
                ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0),
                &persister,
            )
            .expect("sent request");
        managed
            .add_incoming_contact_request(
                ContactRequest::new(contact, owner, 0, 0, 0, vec![0u8; 96], 100, 0),
                &persister,
            )
            .expect("incoming request");
        assert!(managed
            .dashpay()
            .established_contacts()
            .contains_key(&contact));
    }

    fn durable_backend_with_stall(
        stall: Option<Duration>,
    ) -> (
        Arc<RecordingPersister>,
        Arc<Mutex<Option<Duration>>>,
        Arc<AtomicBool>,
    ) {
        let account_round_stored = Arc::new(AtomicBool::new(false));
        let stored_flag = Arc::clone(&account_round_stored);
        let stall_slot = Arc::new(Mutex::new(stall));
        let stall_hook = Arc::clone(&stall_slot);
        let backend = Arc::new(
            RecordingPersister::new()
                .committing_inline()
                .with_stores_dashpay_backfill(true)
                .attesting(
                    PersistenceCapabilities::ATOMIC_CHANGESETS
                        .union(PersistenceCapabilities::ACCOUNT_ADDRESS_POOLS),
                )
                .on_store(move |_wid, cs| {
                    if !cs.account_registrations.is_empty() {
                        if let Some(d) = lock_unpoisoned(&stall_hook).take() {
                            std::thread::sleep(d);
                        }
                        stored_flag.store(true, Ordering::SeqCst);
                    }
                }),
        );
        (backend, stall_slot, account_round_stored)
    }

    fn rounds_covering(backend: &RecordingPersister, contact: Identifier) -> usize {
        backend
            .stored()
            .into_iter()
            .filter_map(|(_, cs)| cs.dashpay_backfill)
            .filter(|record| {
                record
                    .covered()
                    .iter()
                    .any(|entry| entry.contact == contact)
            })
            .count()
    }

    async fn manager_whose_scan_faults_locally(
    ) -> (Arc<PlatformWalletManager<RecordingPersister>>, WalletId) {
        let ctx = TestWalletContext::new_random();
        let mut wallet = ctx.wallet;
        wallet.downgrade_to_external_signable();
        let wallet_id = wallet.compute_wallet_id();
        let managed = ctx.managed_wallet;

        let persister = RecordingPersister::new().loading(move || {
            let mut wallets = BTreeMap::new();
            wallets.insert(
                wallet.compute_wallet_id(),
                ClientWalletStartState {
                    wallet: wallet.clone(),
                    wallet_info: managed.clone(),
                    identity_manager: IdentityManagerStartState::default(),
                    unused_asset_locks: BTreeMap::new(),
                    unconfirmed_outgoing_txs: Vec::new(),
                    dashpay_backfill: Default::default(),
                    funding_issuance_floors: Default::default(),
                },
            );
            ClientStartState {
                wallets,
                ..Default::default()
            }
        });
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(
            Arc::new(mock_testnet_sdk()),
            Arc::new(persister),
            handler,
        ));
        manager
            .load_from_persistor()
            .await
            .expect("the restored wallet must hydrate");
        (manager, wallet_id)
    }

    fn owning_provider() -> SeedCryptoProvider {
        SeedCryptoProvider::from_seed(*seed_for(OWNING_MNEMONIC), Network::Testnet)
    }

    fn foreign_provider() -> SeedCryptoProvider {
        SeedCryptoProvider::from_seed(*seed_for(FOREIGN_MNEMONIC), Network::Testnet)
    }

    async fn run_startup<P: PlatformWalletPersistence + 'static>(
        manager: &PlatformWalletManager<P>,
        wallet_id: &WalletId,
        provider: Option<&SeedCryptoProvider>,
        opts: WalletStartupOptions,
    ) -> WalletStartupOutcome {
        manager
            .start_wallet_subsystems(wallet_id, None, provider, None::<&UnusedSigner>, opts)
            .await
            .expect("bring-up reports rather than raises")
    }

    #[test]
    fn startup_tally_status_precedence_and_outcome_classification() {
        // Proven absence settles and is not retryable.
        let mut t = StartupTally::default();
        t.record_proven_absent();
        assert_eq!(t.status(), WalletStartupStatus::NoIdentity);
        assert!(t.status().identity_is_settled());
        assert!(!t.has_identity());

        // Unreachable discovery is unsettled, retryable, and outranks drain.
        let mut t = StartupTally::default();
        t.record_unreachable();
        t.record_unreachable();
        t.record_discovery_gave_up();
        t.record_drain(0, 0);
        assert_eq!(t.status(), WalletStartupStatus::PartialNoIdentity);
        assert!(!t.status().identity_is_settled());
        assert!(t.status().discovery_worth_retrying());
        assert_eq!(t.discovery_attempts, 2);

        // Local discovery fault is terminal and unsettled.
        let mut t = StartupTally::default();
        t.record_discovery_failed_locally();
        assert_eq!(t.status(), WalletStartupStatus::DiscoveryFailed);
        assert!(!t.status().discovery_worth_retrying());
        assert!(!t.status().identity_is_settled());

        for terminal in [
            WalletStartupStatus::Ready,
            WalletStartupStatus::NoIdentity,
            WalletStartupStatus::PartialAccountsPending,
            WalletStartupStatus::DiscoveryFailed,
            WalletStartupStatus::SeedBindingUnverified,
        ] {
            assert!(!terminal.discovery_worth_retrying(), "{terminal:?}");
        }

        // Clean discovered run and warm local run both reach Ready.
        let mut t = StartupTally::default();
        t.record_discovered(identity());
        t.record_sync_ran();
        t.record_drain(4, 0);
        assert_eq!(t.status(), WalletStartupStatus::Ready);
        assert_eq!(t.discovery_attempts, 1);
        let outcome = t.into_outcome(Duration::from_secs(3));
        assert_eq!(outcome.status, WalletStartupStatus::Ready);
        assert_eq!(outcome.identity_id, Some(identity()));
        assert!(outcome.dashpay_sync_ran);
        assert_eq!(outcome.contact_accounts_drained, 4);
        assert_eq!(outcome.elapsed, Duration::from_secs(3));

        let mut t = StartupTally::default();
        t.record_local_identity(identity());
        t.record_sync_ran();
        t.record_drain(0, 0);
        assert_eq!(t.status(), WalletStartupStatus::Ready);
        assert_eq!(t.discovery_attempts, 0);
        assert!(
            !t.into_outcome(Duration::from_secs(1))
                .identity_scan_incomplete
        );

        // Missing/degraded sync pass or pending drain -> PartialAccountsPending.
        let mut t = StartupTally::default();
        t.record_discovered(identity());
        t.record_drain(0, 0);
        assert!(!t.dashpay_sync_ran);
        assert_eq!(t.status(), WalletStartupStatus::PartialAccountsPending);

        let mut t = StartupTally::default();
        t.record_discovered(identity());
        t.record_sync_ran();
        t.record_drain(2, 3);
        assert_eq!(t.status(), WalletStartupStatus::PartialAccountsPending);
        assert!(t.status().identity_is_settled());

        // SeedBindingUnverified outranks clean drain.
        let mut t = StartupTally::default();
        t.record_discovered(identity());
        t.record_sync_ran();
        t.record_seed_binding_unverified();
        t.record_drain(0, 0);
        assert_eq!(t.status(), WalletStartupStatus::SeedBindingUnverified);
        assert!(t.status().identity_is_settled());
        assert!(!t.status().discovery_worth_retrying());
        let outcome = t.into_outcome(Duration::from_secs(1));
        assert!(outcome.seed_binding_unverified);
        assert_eq!(outcome.status, WalletStartupStatus::SeedBindingUnverified);

        // Incomplete scan keeps otherwise clean run off Ready, does not reopen known identity,
        // and yields to PartialAccountsPending when queue is non-empty.
        let mut t = StartupTally::default();
        t.record_local_identity(identity());
        t.record_unreachable();
        t.record_discovery_gave_up();
        t.record_identity_scan_incomplete();
        t.record_sync_ran();
        t.record_drain(1, 0);
        assert_eq!(t.status(), WalletStartupStatus::IdentityScanIncomplete);
        assert!(t.status().identity_is_settled());
        assert!(t.status().discovery_worth_retrying());
        let outcome = t.into_outcome(Duration::from_secs(1));
        assert!(outcome.identity_scan_incomplete);
        assert_eq!(outcome.identity_id, Some(identity()));

        let mut t = StartupTally::default();
        t.record_local_identity(identity());
        t.record_discovery_failed_locally();
        t.record_identity_scan_incomplete();
        t.record_sync_ran();
        t.record_drain(0, 2);
        assert_eq!(t.status(), WalletStartupStatus::PartialAccountsPending);
        assert!(t.status().identity_is_settled());
    }

    #[tokio::test(start_paused = true)]
    async fn within_budget_enforces_deadline_before_and_during_execution() {
        let short = Instant::now() + Duration::from_secs(2);
        assert_eq!(
            within_budget(short, async {
                tokio::time::sleep(Duration::from_secs(30)).await;
                "finished"
            })
            .await,
            None
        );

        let long = Instant::now() + Duration::from_secs(10);
        assert_eq!(
            within_budget(long, async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                "finished"
            })
            .await,
            Some("finished")
        );

        let past = Instant::now();
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(within_budget(past, async { "ran" }).await, None);
    }

    #[tokio::test]
    async fn seed_binding_gate_guards_non_empty_drain_and_skips_empty_queue() {
        // Wrong seed blocks drain.
        let (manager, wallet_id) = manager_with_queued_contact_crypto().await;
        assert_eq!(receiving_account_count(&manager, &wallet_id).await, 0);
        assert_eq!(drainable(&manager, &wallet_id).await, 1);

        let blocked = run_startup(
            &manager,
            &wallet_id,
            Some(&foreign_provider()),
            Default::default(),
        )
        .await;
        assert_eq!(blocked.status, WalletStartupStatus::SeedBindingUnverified);
        assert!(blocked.seed_binding_unverified && blocked.contact_accounts_drained == 0);
        assert_eq!(receiving_account_count(&manager, &wallet_id).await, 0);
        assert_eq!(drainable(&manager, &wallet_id).await, 1);

        // Owning seed passes gate and drains.
        let drained = run_startup(
            &manager,
            &wallet_id,
            Some(&owning_provider()),
            Default::default(),
        )
        .await;
        assert!(!drained.seed_binding_unverified);
        assert_ne!(drained.status, WalletStartupStatus::SeedBindingUnverified);
        assert_eq!(drained.contact_accounts_drained, 1);
        assert_eq!(receiving_account_count(&manager, &wallet_id).await, 1);

        // Empty queue skips the gate even with a foreign seed.
        let (manager2, wallet_id2) = manager_with_queued_contact_crypto().await;
        {
            let mut wm = manager2.wallet_manager.write().await;
            let key = PendingContactCryptoKey {
                owner_identity_id: Identifier::from([1u8; 32]),
                contact_id: Identifier::from([2u8; 32]),
                kind: PendingContactCryptoKind::RegisterReceiving,
            };
            wm.get_wallet_info_mut(&wallet_id2)
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&Identifier::from([1u8; 32]))
                .expect("managed identity")
                .dashpay_pending_contact_crypto_mut()
                .retain(|e| e.key() != key);
        }
        assert_eq!(drainable(&manager2, &wallet_id2).await, 0);
        let skipped = run_startup(
            &manager2,
            &wallet_id2,
            Some(&foreign_provider()),
            Default::default(),
        )
        .await;
        assert!(!skipped.seed_binding_unverified);
    }

    #[tokio::test]
    async fn post_drain_sweep_marks_coverage_on_noop_and_durable_backends() {
        let owner = Identifier::from([1u8; 32]);
        let contact = Identifier::from([2u8; 32]);

        let (manager, wallet_id) = manager_with_queued_contact_crypto().await;
        establish_queued_contact(&manager, wallet_id).await;
        let outcome = run_startup(
            &manager,
            &wallet_id,
            Some(&owning_provider()),
            Default::default(),
        )
        .await;
        assert_eq!(outcome.contact_accounts_drained, 1);

        {
            let wm = manager.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("wallet info");
            assert_eq!(info.core_wallet.synced_height(), 0);
            assert!(info
                .identity_manager
                .managed_identity(&owner)
                .expect("managed identity")
                .dashpay()
                .rescan_triggered
                .contains(&contact));
        }
        {
            let mut wm = manager.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .expect("wallet info")
                .core_wallet
                .update_synced_height(200);
        }
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        assert_eq!(
            wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("sweep"),
            None
        );
        assert_eq!(
            manager
                .wallet_manager
                .read()
                .await
                .get_wallet_info(&wallet_id)
                .expect("info")
                .core_wallet
                .synced_height(),
            200
        );

        let (backend, _, _) = durable_backend_with_stall(None);
        let (manager2, wallet_id2) =
            manager_with_queued_contact_crypto_on(Arc::clone(&backend)).await;
        establish_queued_contact(&manager2, wallet_id2).await;
        let outcome2 = run_startup(
            &manager2,
            &wallet_id2,
            Some(&owning_provider()),
            Default::default(),
        )
        .await;
        assert_eq!(outcome2.contact_accounts_drained, 1);
        assert_eq!(rounds_covering(&backend, contact), 1);
    }

    #[tokio::test]
    async fn the_post_drain_sweep_starts_no_store_once_the_budget_is_spent() {
        let owner = Identifier::from([1u8; 32]);
        let contact = Identifier::from([2u8; 32]);
        let budget = Duration::from_secs(1);
        let (backend, stall_slot, account_round_stored) = durable_backend_with_stall(None);
        let (manager, wallet_id) =
            manager_with_queued_contact_crypto_on(Arc::clone(&backend)).await;
        establish_queued_contact(&manager, wallet_id).await;
        account_round_stored.store(false, Ordering::SeqCst);
        *lock_unpoisoned(&stall_slot) = Some(budget + Duration::from_millis(500));

        let outcome = run_startup(
            &manager,
            &wallet_id,
            Some(&owning_provider()),
            WalletStartupOptions {
                budget,
                ..WalletStartupOptions::default()
            },
        )
        .await;

        assert!(account_round_stored.load(Ordering::SeqCst));
        assert_eq!(outcome.contact_accounts_drained, 1);
        assert_eq!(rounds_covering(&backend, contact), 0);

        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        {
            let wm = manager.wallet_manager.read().await;
            assert!(!wm
                .get_wallet_info(&wallet_id)
                .expect("wallet info")
                .identity_manager
                .managed_identity(&owner)
                .expect("managed identity")
                .dashpay()
                .rescan_triggered
                .contains(&contact));
        }

        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("sweep");
        assert_eq!(rounds_covering(&backend, contact), 1);
    }

    #[tokio::test]
    async fn a_contact_pass_that_reached_nobody_is_not_a_completed_sync() {
        let (manager, wallet_id) = manager_with_queued_contact_crypto().await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");

        let report = wallet
            .identity()
            .dashpay()
            .sync_contact_requests_reporting()
            .await
            .expect("report");
        assert_eq!(report.identities_attempted, 1);
        assert_eq!(report.failed_identities.len(), 1);
        assert!(!report.is_complete());
        assert!(report.is_fully_degraded());

        assert!(matches!(
            wallet.identity().dashpay().sync_contact_requests().await,
            Err(PlatformWalletError::ContactSyncUnreachable { identities: 1 })
        ));

        {
            let wm = manager.wallet_manager.read().await;
            let managed = wm
                .get_wallet_info(&wallet_id)
                .expect("wallet info")
                .identity_manager
                .managed_identity(&Identifier::from([1u8; 32]))
                .expect("managed identity");
            assert_eq!(managed.dashpay().high_water_received_ms(), None);
            assert_eq!(managed.dashpay().high_water_sent_ms(), None);
        }

        let outcome = run_startup(
            &manager,
            &wallet_id,
            Some(&owning_provider()),
            WalletStartupOptions::default(),
        )
        .await;
        assert!(!outcome.dashpay_sync_ran);
        assert_eq!(outcome.status, WalletStartupStatus::PartialAccountsPending);
    }

    #[tokio::test]
    async fn a_recorded_incomplete_scan_reaches_the_outcome() {
        let no_time = WalletStartupOptions {
            budget: Duration::ZERO,
            gap_limit: None,
        };
        let (manager, wallet_id) = manager_with_queued_contact_crypto().await;
        let owning = owning_provider();

        let covered_through = {
            let mut wm = manager.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
            info.identity_manager
                .record_identity_scan(wallet_id, IdentityScanStateEntry::incomplete(0, 1, vec![0]));
            let verdict = info
                .identity_manager
                .identity_scan_state(&wallet_id)
                .cloned()
                .expect("planted verdict");
            assert!(!verdict.complete);
            verdict.probed_through
        };

        let outcome = run_startup(&manager, &wallet_id, Some(&owning), no_time).await;
        assert!(outcome.identity_scan_incomplete);
        assert_ne!(outcome.status, WalletStartupStatus::Ready);
        assert!(outcome.identity_id.is_some());

        {
            let mut wm = manager.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .expect("wallet info")
                .identity_manager
                .record_identity_scan(
                    wallet_id,
                    IdentityScanStateEntry::completed(0, covered_through),
                );
        }

        let outcome = run_startup(&manager, &wallet_id, Some(&owning), no_time).await;
        assert!(!outcome.identity_scan_incomplete);
    }

    #[tokio::test]
    async fn local_scan_fault_preserves_folded_identity_or_settles_failed() {
        for fold_identity in [false, true] {
            let (manager, wallet_id) = manager_whose_scan_faults_locally().await;
            if fold_identity {
                let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
                manager
                    .wallet_manager
                    .write()
                    .await
                    .get_wallet_info_mut(&wallet_id)
                    .expect("wallet info")
                    .identity_manager
                    .add_identity(test_identity(1), 0, wallet_id, &persister)
                    .expect("fold identity");
            }
            let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
            let mut tally = StartupTally::default();
            manager
                .discover_identity_with_backoff(
                    &wallet_id,
                    wallet.identity(),
                    None,
                    Some(1),
                    Instant::now() + Duration::from_secs(30),
                    &mut tally,
                )
                .await;
            assert!(tally.discovery_failed_locally);
            if fold_identity {
                assert_eq!(tally.identity_id, Some(Identifier::from([1u8; 32])));
                assert!(
                    tally.has_identity() && tally.status() != WalletStartupStatus::DiscoveryFailed
                );
            } else {
                assert!(
                    !tally.has_identity() && tally.status() == WalletStartupStatus::DiscoveryFailed
                );
            }
        }
    }
}
