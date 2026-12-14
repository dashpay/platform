use super::*;
use zeroize::Zeroizing;

fn identity() -> Identifier {
    Identifier::from([7u8; 32])
}

/// The regression this type exists to prevent, and the one that already
/// shipped once in a client: a scan that came back definitively empty must
/// settle as `NoIdentity`, never as something to retry.
#[test]
fn proven_absence_settles_and_is_not_retryable() {
    let mut tally = StartupTally::default();
    tally.record_proven_absent();

    assert_eq!(tally.status(), WalletStartupStatus::NoIdentity);
    assert!(
        tally.status().identity_is_settled(),
        "a proof of absence is an answer; retrying it cannot change it"
    );
}

/// The opposite case, and the reason the distinction exists at all: never
/// reaching Platform is not evidence of absence.
#[test]
fn unreachable_discovery_is_not_settled() {
    let mut tally = StartupTally::default();
    tally.record_unreachable();
    tally.record_unreachable();
    tally.record_discovery_gave_up();

    assert_eq!(tally.status(), WalletStartupStatus::PartialNoIdentity);
    assert!(!tally.status().identity_is_settled());
    assert_eq!(tally.discovery_attempts, 2);
}

/// A local discovery fault is terminal, unlike an unreachable Platform.
/// The branch that produces it says the failure will not fix itself, so
/// reporting it as retryable would send clients on a futile rescan.
#[test]
fn a_local_discovery_failure_is_terminal() {
    let mut tally = StartupTally::default();
    tally.record_discovery_failed_locally();

    assert_eq!(tally.status(), WalletStartupStatus::DiscoveryFailed);
    assert!(
        !tally.status().discovery_worth_retrying(),
        "the same local fault will still be there next time"
    );
    assert!(
        !tally.status().identity_is_settled(),
        "terminal is not the same as answered — we still do not know"
    );
}

/// Both leave the identity question open, but only one is worth asking
/// again. Keeping that asymmetry visible is the point of the two methods.
#[test]
fn only_an_unreachable_platform_is_worth_retrying() {
    let mut unreachable = StartupTally::default();
    unreachable.record_unreachable();
    unreachable.record_discovery_gave_up();
    assert!(unreachable.status().discovery_worth_retrying());

    for terminal in [
        WalletStartupStatus::Ready,
        WalletStartupStatus::NoIdentity,
        WalletStartupStatus::PartialAccountsPending,
        WalletStartupStatus::DiscoveryFailed,
        WalletStartupStatus::SeedBindingUnverified,
    ] {
        assert!(
            !terminal.discovery_worth_retrying(),
            "{terminal:?} must not ask the client to rescan"
        );
    }
}

/// An unreachable Platform outranks a clean drain: the later steps ran
/// against state we know to be incomplete.
#[test]
fn unreachable_discovery_outranks_a_finished_drain() {
    let mut tally = StartupTally::default();
    tally.record_unreachable();
    tally.record_discovery_gave_up();
    tally.record_drain(0, 0);

    assert_eq!(tally.status(), WalletStartupStatus::PartialNoIdentity);
}

#[test]
fn identity_found_and_drained_is_ready() {
    let mut tally = StartupTally::default();
    tally.record_discovered(identity());
    tally.record_sync_ran();
    tally.record_drain(4, 0);

    assert_eq!(tally.status(), WalletStartupStatus::Ready);
    assert_eq!(tally.discovery_attempts, 1);
}

/// A warm launch: the identity was already on file, so no scan ran at all.
#[test]
fn local_identity_needs_no_discovery_attempt() {
    let mut tally = StartupTally::default();
    tally.record_local_identity(identity());
    tally.record_sync_ran();
    tally.record_drain(0, 0);

    assert_eq!(tally.status(), WalletStartupStatus::Ready);
    assert_eq!(
        tally.discovery_attempts, 0,
        "a known identity must not cost a network scan"
    );
}

/// An empty drain queue is not evidence of readiness on its own. Without a
/// completed contact pass there may be requests nobody has looked at, whose
/// account builds were therefore never enqueued — reporting `Ready` would
/// promise addresses this call never prepared.
#[test]
fn an_empty_queue_without_a_contact_pass_is_not_ready() {
    let mut tally = StartupTally::default();
    tally.record_discovered(identity());
    tally.record_drain(0, 0);

    assert!(!tally.dashpay_sync_ran);
    assert_eq!(tally.status(), WalletStartupStatus::PartialAccountsPending);
}

#[test]
fn queued_builds_report_as_pending() {
    let mut tally = StartupTally::default();
    tally.record_discovered(identity());
    tally.record_sync_ran();
    tally.record_drain(2, 3);

    assert_eq!(tally.status(), WalletStartupStatus::PartialAccountsPending);
    assert!(
        tally.status().identity_is_settled(),
        "the identity question is answered even though the drain is not done"
    );
}

/// `has_identity` gates the sync and drain steps, so it must not be fooled
/// by a proven absence.
#[test]
fn proven_absence_has_no_identity_to_sync_for() {
    let mut tally = StartupTally::default();
    tally.record_proven_absent();

    assert!(!tally.has_identity());
}

/// A contact pass that could not read some identities' documents is not a
/// completed pass, and the whole point of tracking that is to keep it off
/// `Ready`. `Ready` promises the DIP-15 addresses exist before Core SPV
/// starts; a degraded pass never enqueued the account builds for the
/// identities it missed, so the queue being empty proves nothing.
#[test]
fn a_degraded_contact_pass_is_not_ready_even_with_an_empty_queue() {
    let mut tally = StartupTally::default();
    tally.record_discovered(identity());
    // Deliberately no `record_sync_ran` — this is what startup does when
    // the report comes back degraded.
    tally.record_drain(0, 0);

    assert_eq!(tally.status(), WalletStartupStatus::PartialAccountsPending);
    assert!(!tally.dashpay_sync_ran);
}

/// The wrong-seed ending outranks every other non-discovery verdict,
/// including a clean-looking drain. With an empty queue the run is
/// otherwise indistinguishable from a healthy one, and reporting it as
/// `Ready` would hide the single condition here that points at a host
/// misconfiguration rather than at Platform being slow.
#[test]
fn an_unverified_seed_binding_outranks_a_clean_drain() {
    let mut tally = StartupTally::default();
    tally.record_discovered(identity());
    tally.record_sync_ran();
    tally.record_seed_binding_unverified();
    tally.record_drain(0, 0);

    assert_eq!(tally.status(), WalletStartupStatus::SeedBindingUnverified);
    assert!(
        tally.status().identity_is_settled(),
        "the identity was found; it is the drain that did not run"
    );
    assert!(!tally.status().discovery_worth_retrying());
}

/// The outcome carries the flag so a client can tell "nothing was queued"
/// from "we refused to derive".
#[test]
fn an_unverified_seed_binding_reaches_the_outcome() {
    let mut tally = StartupTally::default();
    tally.record_discovered(identity());
    tally.record_sync_ran();
    tally.record_seed_binding_unverified();

    let outcome = tally.into_outcome(Duration::from_secs(1));
    assert!(outcome.seed_binding_unverified);
    assert_eq!(outcome.status, WalletStartupStatus::SeedBindingUnverified);
}

/// A rescan forced by an incomplete prior scan can reach the
/// discovery-failure branches with an identity already on file. Those
/// statuses say "the identity question is still open", which would be a
/// lie here — and it would also hide a sync and drain that both ran. But
/// the rescan failing is not nothing either: it means the scan gap that
/// forced it is still there.
///
/// Asserting `Ready` for the unreachable half would pin the very defect
/// the `identity_scan_incomplete` signal exists to close — a launch that
/// knows its identity set is partial reporting the status that promises it
/// is complete. Both halves keep their real subject (the identity must not
/// be re-opened) and assert the gap is reported.
#[test]
fn a_failed_rescan_reports_the_scan_gap_without_reopening_the_identity() {
    // The scenario the name describes: the prior verdict said incomplete,
    // which is the only reason a rescan ran at all, and it is still
    // incomplete afterwards.
    let mut unreachable = StartupTally::default();
    unreachable.record_local_identity(identity());
    unreachable.record_unreachable();
    unreachable.record_discovery_gave_up();
    unreachable.record_identity_scan_incomplete();
    unreachable.record_sync_ran();
    unreachable.record_drain(1, 0);
    assert_eq!(
        unreachable.status(),
        WalletStartupStatus::IdentityScanIncomplete,
        "a launch whose rescan never closed the gap has not established the identity set"
    );
    assert!(
        unreachable.status().identity_is_settled(),
        "the identity that WAS found is real; only the set around it is open"
    );
    assert!(
        unreachable.status().discovery_worth_retrying(),
        "the unanswered indices are exactly what another scan could answer"
    );

    let mut local_fault = StartupTally::default();
    local_fault.record_local_identity(identity());
    local_fault.record_discovery_failed_locally();
    local_fault.record_identity_scan_incomplete();
    local_fault.record_sync_ran();
    local_fault.record_drain(0, 2);
    assert_eq!(
        local_fault.status(),
        WalletStartupStatus::PartialAccountsPending,
        "a pending contact queue still outranks the scan gap in the status"
    );
    assert!(
        local_fault.status().identity_is_settled(),
        "a local discovery fault must not re-open an identity that is on file"
    );
}

/// The corrected verdict, isolated: an otherwise perfectly clean run — an
/// identity, a completed contact pass, an empty queue — is still not
/// `Ready` while the scan that produced that identity is on record as
/// having left indices unanswered. `Ready` promises a settled identity
/// set, and this run cannot promise one.
#[test]
fn an_incomplete_scan_keeps_an_otherwise_clean_run_off_ready() {
    let mut tally = StartupTally::default();
    tally.record_local_identity(identity());
    tally.record_sync_ran();
    tally.record_identity_scan_incomplete();
    tally.record_drain(1, 0);

    assert_eq!(tally.status(), WalletStartupStatus::IdentityScanIncomplete);

    let outcome = tally.into_outcome(Duration::from_secs(1));
    assert!(
        outcome.identity_scan_incomplete,
        "the flag must reach the client even where the status is outranked"
    );
    assert_eq!(outcome.identity_id, Some(identity()));
}

/// The other direction, and the reason the check reads the recorded
/// verdict rather than the discovery counters: the identical run with a
/// scan that answered every index it probed IS `Ready`. Without this the
/// test above would keep passing if the signal were stuck on.
#[test]
fn a_complete_scan_reaches_ready() {
    let mut tally = StartupTally::default();
    tally.record_local_identity(identity());
    tally.record_sync_ran();
    tally.record_drain(1, 0);

    assert_eq!(tally.status(), WalletStartupStatus::Ready);

    let outcome = tally.into_outcome(Duration::from_secs(1));
    assert!(!outcome.identity_scan_incomplete);
}

/// Every network step is abandonable, so `within_budget` must return
/// `None` rather than run a future past the deadline. This is the guard for
/// the gap review found: bounding only the discovery retries let a stalled
/// sync or drain hold Core SPV well past `budget`.
#[tokio::test(start_paused = true)]
async fn within_budget_abandons_a_step_that_outlasts_the_deadline() {
    let deadline = Instant::now() + Duration::from_secs(2);
    let slow = async {
        tokio::time::sleep(Duration::from_secs(30)).await;
        "finished"
    };
    assert_eq!(within_budget(deadline, slow).await, None);
}

#[tokio::test(start_paused = true)]
async fn within_budget_returns_a_step_that_fits() {
    let deadline = Instant::now() + Duration::from_secs(10);
    let quick = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        "finished"
    };
    assert_eq!(within_budget(deadline, quick).await, Some("finished"));
}

/// A deadline already in the past must not start the step at all.
#[tokio::test(start_paused = true)]
async fn within_budget_skips_once_the_deadline_has_passed() {
    let deadline = Instant::now();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(within_budget(deadline, async { "ran" }).await, None);
}

// ---------------------------------------------------------------------
// End-to-end: the seed-binding gate in front of the drain.
//
// Driven through the real `start_wallet_subsystems` over a mock SDK, so
// what is asserted is the sequence's actual behaviour rather than a
// restatement of the tally rules above.
// ---------------------------------------------------------------------

/// Canonical all-`abandon` BIP-39 vector — the seed
/// `test_platform_wallet_manager` builds its wallet from.
const OWNING_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";
/// A different valid BIP-39 vector: the mis-mapped Keychain slot.
const FOREIGN_MNEMONIC: &str =
    "legal winner thank year wave sausage worth useful legal winner thank yellow";

/// Only ever passed as `None`, so the sequence skips the DIP-15
/// auto-accept pass — but the generic still has to be named.
#[derive(Debug)]
struct UnusedSigner;

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for UnusedSigner {
    async fn sign(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<dpp::platform_value::BinaryData, dpp::ProtocolError> {
        unreachable!("the auto-accept pass is never reached with a None signer")
    }

    async fn sign_create_witness(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<dpp::address_funds::AddressWitness, dpp::ProtocolError> {
        unreachable!("the auto-accept pass is never reached with a None signer")
    }

    fn can_sign_with(&self, _key: &IdentityPublicKey) -> bool {
        false
    }
}

fn seed_for(phrase: &str) -> Zeroizing<[u8; 64]> {
    use key_wallet::mnemonic::Mnemonic;
    Mnemonic::from_phrase(phrase)
        .expect("valid test mnemonic")
        .to_seed("")
}

fn test_identity(id_byte: u8) -> dpp::identity::Identity {
    use dpp::identity::v0::IdentityV0;
    dpp::identity::Identity::V0(IdentityV0 {
        id: Identifier::from([id_byte; 32]),
        public_keys: std::collections::BTreeMap::new(),
        balance: 0,
        revision: 0,
    })
}

/// A manager holding one wallet that owns one identity with a single
/// queued `RegisterReceiving` op — the smallest state in which the drain
/// has real work, and the op that derives a contact receiving xpub
/// straight from the provider with no network round trip.
async fn manager_with_queued_contact_crypto() -> (
    std::sync::Arc<crate::PlatformWalletManager<crate::test_support::NoopTestPersister>>,
    WalletId,
) {
    manager_with_queued_contact_crypto_on(std::sync::Arc::new(
        crate::test_support::NoopTestPersister,
    ))
    .await
}

/// [`manager_with_queued_contact_crypto`] over a caller-supplied backend.
async fn manager_with_queued_contact_crypto_on<P>(
    backend: std::sync::Arc<P>,
) -> (std::sync::Arc<crate::PlatformWalletManager<P>>, WalletId)
where
    P: crate::changeset::PlatformWalletPersistence + 'static,
{
    use crate::changeset::{
        upsert_pending_contact_crypto, PendingContactCrypto, PendingContactCryptoOp,
    };
    use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};

    let (manager, wallet_id) =
        crate::test_support::test_platform_wallet_manager_with(backend).await;
    let persister = WalletPersister::new(wallet_id, std::sync::Arc::new(NoPlatformPersistence));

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

/// Count the DashPay receiving accounts the wallet is watching. The thing
/// a wrong-seed drain would corrupt: `register_contact_account` keys its
/// existence check on `(index, us, them)` and NOT on the xpub, so an
/// account written from the wrong seed is never revisited.
async fn receiving_account_count(
    manager: &crate::PlatformWalletManager<crate::test_support::NoopTestPersister>,
    wallet_id: &WalletId,
) -> usize {
    let wm = manager.wallet_manager.read().await;
    wm.get_wallet_info(wallet_id)
        .map(|info| info.core_wallet.accounts.dashpay_receival_accounts.len())
        .unwrap_or(0)
}

async fn drainable(
    manager: &crate::PlatformWalletManager<crate::test_support::NoopTestPersister>,
    wallet_id: &WalletId,
) -> usize {
    let wallet = manager.get_wallet(wallet_id).await.expect("wallet");
    wallet
        .identity()
        .dashpay()
        .drainable_contact_crypto_count()
        .await
}

/// The defect this gate closes: a provider resolving someone else's seed
/// derives contact receiving xpubs that are written once and never
/// corrected, so the wallet watches addresses nobody pays to. The drain
/// must not run at all, and the queue must survive intact for the next
/// signer-present attempt.
#[tokio::test]
async fn a_wrong_seed_provider_never_reaches_the_drain() {
    use crate::wallet::identity::network::SeedCryptoProvider;

    let (manager, wallet_id) = manager_with_queued_contact_crypto().await;
    assert_eq!(receiving_account_count(&manager, &wallet_id).await, 0);
    assert_eq!(drainable(&manager, &wallet_id).await, 1);

    let foreign =
        SeedCryptoProvider::from_seed(*seed_for(FOREIGN_MNEMONIC), key_wallet::Network::Testnet);
    let outcome = manager
        .start_wallet_subsystems(
            &wallet_id,
            None,
            Some(&foreign),
            None::<&UnusedSigner>,
            WalletStartupOptions::default(),
        )
        .await
        .expect("a wrong seed is reported, not raised");

    assert_eq!(outcome.status, WalletStartupStatus::SeedBindingUnverified);
    assert!(outcome.seed_binding_unverified);
    assert_eq!(
        outcome.contact_accounts_drained, 0,
        "nothing may be drained with a provider that does not own the wallet"
    );
    assert_eq!(
        receiving_account_count(&manager, &wallet_id).await,
        0,
        "not one contact account may be registered from the wrong seed"
    );
    assert_eq!(
        drainable(&manager, &wallet_id).await,
        1,
        "the queue must survive so the next signer-present drain can do the work"
    );
}

/// The other half: the wallet's own seed passes the gate and the drain
/// runs. Without this the test above would also pass if the gate simply
/// refused everything.
#[tokio::test]
async fn the_owning_seed_passes_the_gate_and_the_drain_runs() {
    use crate::wallet::identity::network::SeedCryptoProvider;

    let (manager, wallet_id) = manager_with_queued_contact_crypto().await;
    let owning =
        SeedCryptoProvider::from_seed(*seed_for(OWNING_MNEMONIC), key_wallet::Network::Testnet);

    let outcome = manager
        .start_wallet_subsystems(
            &wallet_id,
            None,
            Some(&owning),
            None::<&UnusedSigner>,
            WalletStartupOptions::default(),
        )
        .await
        .expect("bring-up reports rather than raises");

    assert!(
        !outcome.seed_binding_unverified,
        "the wallet's own seed must bind"
    );
    assert_ne!(outcome.status, WalletStartupStatus::SeedBindingUnverified);
    assert_eq!(
        outcome.contact_accounts_drained, 1,
        "the queued RegisterReceiving op must have been completed"
    );
    assert_eq!(
        receiving_account_count(&manager, &wallet_id).await,
        1,
        "the contact receiving account must exist after a verified drain"
    );
}

/// The drain creates the receival accounts AFTER the DashPay sync has
/// already run its rescan sweep, so that sweep saw none of them. Startup
/// therefore runs the sweep once more once the drain has produced
/// something. This pins the consequence: the freshly drained contact is
/// marked covered while `synced_height` is still 0, so when the full
/// historical scan later advances past its funding height the recurring
/// sweep does not rewind mid-session to backfill a contact the scan had
/// already covered.
#[tokio::test]
async fn the_post_drain_sweep_marks_the_drained_contact_covered() {
    use crate::wallet::identity::network::SeedCryptoProvider;
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

    let owner = Identifier::from([1u8; 32]);
    let contact = Identifier::from([2u8; 32]);
    let (manager, wallet_id) = manager_with_queued_contact_crypto().await;
    establish_queued_contact(&manager, wallet_id).await;
    let owning =
        SeedCryptoProvider::from_seed(*seed_for(OWNING_MNEMONIC), key_wallet::Network::Testnet);

    let outcome = manager
        .start_wallet_subsystems(
            &wallet_id,
            None,
            Some(&owning),
            None::<&UnusedSigner>,
            WalletStartupOptions::default(),
        )
        .await
        .expect("bring-up reports rather than raises");
    assert_eq!(outcome.contact_accounts_drained, 1);

    {
        let wm = manager.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("wallet info");
        assert_eq!(
            info.core_wallet.synced_height(),
            0,
            "bring-up runs before SPV starts; the sweep must not have rewound anything"
        );
        assert!(
            info.identity_manager
                .managed_identity(&owner)
                .expect("managed identity")
                .dashpay()
                .rescan_triggered
                .contains(&contact),
            "the post-drain sweep must mark the drained contact covered by the coming scan"
        );
    }

    // Advance the scan past the contact's funding height. The mark must
    // hold: no rewind, because the full scan already covered it.
    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
        info.core_wallet.update_synced_height(200);
    }
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("sweep"),
        None,
        "a contact covered by the full historical scan must never trigger a rewind"
    );
    let wm = manager.wallet_manager.read().await;
    assert_eq!(
        wm.get_wallet_info(&wallet_id)
            .expect("wallet info")
            .core_wallet
            .synced_height(),
        200
    );
}

/// Give the queued contact both requests, ours and its reply (funded at
/// 100), so the pair auto-establishes the relationship. The rescan sweep
/// only handles an ESTABLISHED contact, from its request pair's height.
async fn establish_queued_contact<P>(manager: &crate::PlatformWalletManager<P>, wallet_id: WalletId)
where
    P: crate::changeset::PlatformWalletPersistence + 'static,
{
    use crate::wallet::identity::ContactRequest;
    use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};

    let owner = Identifier::from([1u8; 32]);
    let contact = Identifier::from([2u8; 32]);
    let persister = WalletPersister::new(wallet_id, std::sync::Arc::new(NoPlatformPersistence));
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
        .expect("sent request persists");
    managed
        .add_incoming_contact_request(
            ContactRequest::new(contact, owner, 0, 0, 0, vec![0u8; 96], 100, 0),
            &persister,
        )
        .expect("incoming request persists");
    assert!(
        managed
            .dashpay()
            .established_contacts()
            .contains_key(&contact),
        "the request pair establishes the contact the sweep handles"
    );
}

/// A backend that persists backfill coverage, so the post-drain sweep
/// stores inline rather than staying in memory: inline commits, atomic
/// rounds and account writers, plus the backfill slot. Records the
/// coverage each round carried, and can hold the drain's account round
/// past the startup deadline — a slow host transaction.
#[derive(Default)]
struct DurableStartupBackend {
    /// Coverage carried by each stored round that had a backfill record.
    backfill_rounds: std::sync::Mutex<Vec<crate::changeset::DashPayBackfillRecord>>,
    /// Whether a round carrying an account registration was stored.
    account_round_stored: std::sync::atomic::AtomicBool,
    /// When set, the next account round blocks this long before
    /// committing.
    stall_account_round: std::sync::Mutex<Option<Duration>>,
}

impl crate::changeset::PlatformWalletPersistence for DurableStartupBackend {
    fn store_commits_inline(&self) -> bool {
        true
    }

    fn stores_dashpay_backfill(&self) -> bool {
        true
    }

    fn persistence_capabilities(&self) -> crate::changeset::PersistenceCapabilities {
        use crate::changeset::PersistenceCapabilities as C;
        C::ATOMIC_CHANGESETS.union(C::ACCOUNT_ADDRESS_POOLS)
    }

    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: crate::changeset::PlatformWalletChangeSet,
    ) -> Result<(), crate::changeset::PersistenceError> {
        if !changeset.account_registrations.is_empty() {
            if let Some(stall) = self.stall_account_round.lock().unwrap().take() {
                std::thread::sleep(stall);
            }
            self.account_round_stored
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        if let Some(record) = changeset.dashpay_backfill {
            self.backfill_rounds.lock().unwrap().push(record);
        }
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), crate::changeset::PersistenceError> {
        Ok(())
    }

    fn load(
        &self,
    ) -> Result<crate::changeset::ClientStartState, crate::changeset::PersistenceError> {
        Ok(crate::changeset::ClientStartState::default())
    }
}

fn rounds_covering(backend: &DurableStartupBackend, contact: Identifier) -> usize {
    backend
        .backfill_rounds
        .lock()
        .unwrap()
        .iter()
        .filter(|record| {
            record
                .covered()
                .iter()
                .any(|entry| entry.contact == contact)
        })
        .count()
}

/// On a backend that persists coverage, the post-drain sweep is a real
/// store, not a memory-only pass: the drained contact reaches the host as
/// covered on the same bring-up.
#[tokio::test]
async fn the_post_drain_sweep_stores_coverage_on_a_durable_backend() {
    use crate::wallet::identity::network::SeedCryptoProvider;

    let contact = Identifier::from([2u8; 32]);
    let backend = std::sync::Arc::new(DurableStartupBackend::default());
    let (manager, wallet_id) = manager_with_queued_contact_crypto_on(backend.clone()).await;
    establish_queued_contact(&manager, wallet_id).await;
    let owning =
        SeedCryptoProvider::from_seed(*seed_for(OWNING_MNEMONIC), key_wallet::Network::Testnet);

    let outcome = manager
        .start_wallet_subsystems(
            &wallet_id,
            None,
            Some(&owning),
            None::<&UnusedSigner>,
            WalletStartupOptions::default(),
        )
        .await
        .expect("bring-up reports rather than raises");

    assert_eq!(outcome.contact_accounts_drained, 1);
    assert_eq!(
        rounds_covering(&backend, contact),
        1,
        "the post-drain sweep must store the drained contact's coverage"
    );
}

/// The post-drain sweep stores inline on a durable backend, so it must
/// respect the startup budget like every other step that can block. A
/// drain whose last host write ran past the deadline still completes and
/// is counted, but no further store is started: bring-up returns, and the
/// contact is left for the first sweep after SPV starts.
#[tokio::test]
async fn the_post_drain_sweep_starts_no_store_once_the_budget_is_spent() {
    use crate::wallet::identity::network::SeedCryptoProvider;

    let owner = Identifier::from([1u8; 32]);
    let contact = Identifier::from([2u8; 32]);
    let budget = Duration::from_secs(1);
    let backend = std::sync::Arc::new(DurableStartupBackend::default());
    let (manager, wallet_id) = manager_with_queued_contact_crypto_on(backend.clone()).await;
    establish_queued_contact(&manager, wallet_id).await;
    *backend.stall_account_round.lock().unwrap() = Some(budget + Duration::from_millis(500));
    let owning =
        SeedCryptoProvider::from_seed(*seed_for(OWNING_MNEMONIC), key_wallet::Network::Testnet);

    let outcome = manager
        .start_wallet_subsystems(
            &wallet_id,
            None,
            Some(&owning),
            None::<&UnusedSigner>,
            WalletStartupOptions {
                budget,
                ..WalletStartupOptions::default()
            },
        )
        .await
        .expect("bring-up reports rather than raises");

    assert!(
        backend
            .account_round_stored
            .load(std::sync::atomic::Ordering::SeqCst),
        "the drain's account round is the write held past the deadline"
    );
    assert_eq!(outcome.contact_accounts_drained, 1);
    assert_eq!(
        rounds_covering(&backend, contact),
        0,
        "no coverage store may start once the budget is spent"
    );
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    {
        let wm = manager.wallet_manager.read().await;
        assert!(
            !wm.get_wallet_info(&wallet_id)
                .expect("wallet info")
                .identity_manager
                .managed_identity(&owner)
                .expect("managed identity")
                .dashpay()
                .rescan_triggered
                .contains(&contact),
            "a skipped sweep leaves the contact unhandled"
        );
    }

    // The next sweep picks it up.
    wallet
        .identity()
        .dashpay()
        .reconcile_dashpay_rescan()
        .await
        .expect("sweep");
    assert_eq!(rounds_covering(&backend, contact), 1);
}

/// The gate is paid for only when there is something to protect. An empty
/// queue means the drain would derive nothing, so no key material is
/// resolved — which is what keeps this affordable on a warm launch.
/// Proven with a provider that would FAIL the check: reaching a status
/// other than `SeedBindingUnverified` shows it was never consulted.
#[tokio::test]
async fn an_empty_queue_skips_the_gate_entirely() {
    use crate::changeset::{PendingContactCryptoKey, PendingContactCryptoKind};
    use crate::wallet::identity::network::SeedCryptoProvider;

    let (manager, wallet_id) = manager_with_queued_contact_crypto().await;
    // Empty the queue so the drain has nothing to do.
    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
        let managed = info
            .identity_manager
            .managed_identity_mut(&Identifier::from([1u8; 32]))
            .expect("managed identity");
        let key = PendingContactCryptoKey {
            owner_identity_id: Identifier::from([1u8; 32]),
            contact_id: Identifier::from([2u8; 32]),
            kind: PendingContactCryptoKind::RegisterReceiving,
        };
        managed
            .dashpay_pending_contact_crypto_mut()
            .retain(|e| e.key() != key);
    }
    assert_eq!(drainable(&manager, &wallet_id).await, 0);

    let foreign =
        SeedCryptoProvider::from_seed(*seed_for(FOREIGN_MNEMONIC), key_wallet::Network::Testnet);
    let outcome = manager
        .start_wallet_subsystems(
            &wallet_id,
            None,
            Some(&foreign),
            None::<&UnusedSigner>,
            WalletStartupOptions::default(),
        )
        .await
        .expect("bring-up reports rather than raises");

    assert!(
        !outcome.seed_binding_unverified,
        "with nothing to drain the binding check must not run at all"
    );
}

/// The F1 regression, end to end and against a Platform that answers
/// nothing (the mock SDK fails every contact fetch, which is exactly the
/// DAPI-unreachable shape).
///
/// Before the fix this pass returned `Ok(vec![])`, startup called
/// `record_sync_ran`, and a wallet whose contacts had never been read
/// reported `Ready` — the status that promises every contact's DIP-15
/// addresses exist before Core SPV starts.
#[tokio::test]
async fn a_contact_pass_that_reached_nobody_is_not_a_completed_sync() {
    use crate::wallet::identity::network::SeedCryptoProvider;

    let (manager, wallet_id) = manager_with_queued_contact_crypto().await;
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");

    // The pass itself: one identity attempted, none reached.
    let report = wallet
        .identity()
        .dashpay()
        .sync_contact_requests_reporting()
        .await
        .expect("the pass returns a report");
    assert_eq!(report.identities_attempted, 1);
    assert_eq!(report.failed_identities.len(), 1);
    assert!(!report.is_complete());
    assert!(report.is_fully_degraded());

    // The back-compat return shape must not render this as success.
    let err = wallet
        .identity()
        .dashpay()
        .sync_contact_requests()
        .await
        .expect_err("reaching nobody must not look like an empty result");
    assert!(
        matches!(
            err,
            PlatformWalletError::ContactSyncUnreachable { identities: 1 }
        ),
        "expected ContactSyncUnreachable, got: {err:?}"
    );

    // The cursors stayed put, so the next sweep re-requests the same
    // range — this is what makes the failure retried rather than buried.
    {
        let wm = manager.wallet_manager.read().await;
        let managed = wm
            .get_wallet_info(&wallet_id)
            .expect("wallet info")
            .identity_manager
            .managed_identity(&Identifier::from([1u8; 32]))
            .expect("managed identity");
        assert_eq!(
            managed.dashpay().high_water_received_ms(),
            None,
            "a failed fetch must not advance the cursor past requests it never read"
        );
        assert_eq!(managed.dashpay().high_water_sent_ms(), None);
    }

    // And the sequence must not record it as a sync that ran.
    let owning =
        SeedCryptoProvider::from_seed(*seed_for(OWNING_MNEMONIC), key_wallet::Network::Testnet);
    let outcome = manager
        .start_wallet_subsystems(
            &wallet_id,
            None,
            Some(&owning),
            None::<&UnusedSigner>,
            WalletStartupOptions::default(),
        )
        .await
        .expect("bring-up reports rather than raises");

    assert!(
        !outcome.dashpay_sync_ran,
        "a pass that read none of the wallet's identities is not a completed sync"
    );
    assert_ne!(
        outcome.status,
        WalletStartupStatus::Ready,
        "Ready promises contact addresses this call never prepared"
    );
    assert_eq!(outcome.status, WalletStartupStatus::PartialAccountsPending);
}

/// The wire-up, end to end: the sequence reads the wallet's RECORDED scan
/// verdict once discovery is done and carries it out on the outcome.
///
/// Reading the verdict rather than inferring from this call's discovery
/// counters is the point — a launch that took the warm shortcut, or whose
/// rescan was abandoned before it started, still has to report the gap the
/// wallet is on record as having, and neither of those launches has a
/// discovery counter to infer it from.
///
/// Driven with a zero budget so no branch depends on network timing: every
/// step is abandoned at its deadline and what is asserted is purely which
/// verdict came out. The incomplete verdict is planted through the same
/// `record_identity_scan` the scans use: registration records none (the
/// wallet is external-signable by then, so the resident-key probe never
/// runs), and it is the accessor's own documented contract that an absent
/// verdict reads as unknown rather than incomplete.
#[tokio::test]
async fn a_recorded_incomplete_scan_reaches_the_outcome() {
    use crate::changeset::IdentityScanStateEntry;
    use crate::wallet::identity::network::SeedCryptoProvider;

    let no_time = WalletStartupOptions {
        budget: Duration::ZERO,
        gap_limit: None,
    };

    let (manager, wallet_id) = manager_with_queued_contact_crypto().await;
    let owning =
        SeedCryptoProvider::from_seed(*seed_for(OWNING_MNEMONIC), key_wallet::Network::Testnet);

    // The wallet arrives with an unanswered index on record — the verdict
    // an abandoned scan leaves behind (index 0 probed, unanswered),
    // recorded the way the scans record theirs.
    let covered_through;
    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
        info.identity_manager
            .record_identity_scan(wallet_id, IdentityScanStateEntry::incomplete(0, 1, vec![0]));
        let verdict = info
            .identity_manager
            .identity_scan_state(&wallet_id)
            .cloned()
            .expect("precondition: the planted verdict is on record");
        assert!(
            !verdict.complete,
            "precondition: that verdict must be the incomplete one"
        );
        covered_through = verdict.probed_through;
    }

    let outcome = manager
        .start_wallet_subsystems(
            &wallet_id,
            None,
            Some(&owning),
            None::<&UnusedSigner>,
            no_time,
        )
        .await
        .expect("bring-up reports rather than raises");

    assert!(
        outcome.identity_scan_incomplete,
        "the recorded gap must reach the client: {outcome:?}"
    );
    assert_ne!(
        outcome.status,
        WalletStartupStatus::Ready,
        "Ready promises an identity set this launch did not establish"
    );
    assert!(
        outcome.identity_id.is_some(),
        "the identity that IS known must still be reported"
    );

    // The other direction, through the same sequence: once the scan is on
    // record as having answered everything it probed, the signal clears.
    // Without this the assertion above would keep passing if the flag were
    // simply stuck on.
    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
        // Coverage matters: a verdict only clears the gaps it walked, so
        // this stand-in for a clean rescan has to span the same indices
        // the planted verdict left unanswered.
        info.identity_manager.record_identity_scan(
            wallet_id,
            IdentityScanStateEntry::completed(0, covered_through),
        );
    }

    let outcome = manager
        .start_wallet_subsystems(
            &wallet_id,
            None,
            Some(&owning),
            None::<&UnusedSigner>,
            no_time,
        )
        .await
        .expect("bring-up reports rather than raises");

    assert!(
        !outcome.identity_scan_incomplete,
        "a complete verdict leaves nothing to report: {outcome:?}"
    );
}

#[test]
fn outcome_carries_the_tally_through() {
    let mut tally = StartupTally::default();
    tally.record_discovered(identity());
    tally.record_sync_ran();
    tally.record_drain(1, 0);

    let outcome = tally.into_outcome(Duration::from_secs(3));
    assert_eq!(outcome.status, WalletStartupStatus::Ready);
    assert_eq!(outcome.identity_id, Some(identity()));
    assert!(outcome.dashpay_sync_ran);
    assert_eq!(outcome.contact_accounts_drained, 1);
    assert_eq!(outcome.elapsed, Duration::from_secs(3));
}
// ---------------------------------------------------------------------
// Discovery mutates identity state incrementally, so a fault raised
// part-way through does not mean the wallet owns nothing.
// ---------------------------------------------------------------------

/// Persister handing back one already-persisted wallet, the way a restored
/// launch hydrates. Its wallet is `ExternalSignable` — the Keychain-backed
/// shape whose seed lives outside the process — which is what makes the
/// resident-key derive inside `discover` fail with a LOCAL fault rather
/// than an unreachable-Platform one.
struct RestoredWalletPersister {
    wallet: key_wallet::Wallet,
    managed: key_wallet::wallet::ManagedWalletInfo,
}

impl crate::changeset::PlatformWalletPersistence for RestoredWalletPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: crate::changeset::PlatformWalletChangeSet,
    ) -> Result<(), crate::changeset::PersistenceError> {
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), crate::changeset::PersistenceError> {
        Ok(())
    }

    fn load(
        &self,
    ) -> Result<crate::changeset::ClientStartState, crate::changeset::PersistenceError> {
        let mut wallets = std::collections::BTreeMap::new();
        wallets.insert(
            self.wallet.compute_wallet_id(),
            crate::changeset::ClientWalletStartState {
                wallet: self.wallet.clone(),
                wallet_info: self.managed.clone(),
                identity_manager: crate::changeset::IdentityManagerStartState::default(),
                unused_asset_locks: std::collections::BTreeMap::new(),
                unconfirmed_outgoing_txs: Vec::new(),
                dashpay_backfill: Default::default(),
                funding_issuance_floors: Default::default(),
            },
        );
        Ok(crate::changeset::ClientStartState {
            wallets,
            ..Default::default()
        })
    }
}

struct RestoreEventHandler;
impl crate::events::EventHandler for RestoreEventHandler {}
impl crate::events::PlatformEventHandler for RestoreEventHandler {}

/// A hydrated manager holding one external-signable wallet: a scan on it
/// cannot derive from resident key material, so `discover` returns a local
/// fault instead of an unanswered-probe one.
async fn manager_whose_scan_faults_locally() -> (
    std::sync::Arc<crate::PlatformWalletManager<RestoredWalletPersister>>,
    WalletId,
) {
    let ctx = key_wallet::test_utils::TestWalletContext::new_random();
    let mut wallet = ctx.wallet;
    wallet.downgrade_to_external_signable();
    let wallet_id = wallet.compute_wallet_id();

    let manager = std::sync::Arc::new(crate::PlatformWalletManager::new(
        std::sync::Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk")),
        std::sync::Arc::new(RestoredWalletPersister {
            wallet,
            managed: ctx.managed_wallet,
        }),
        std::sync::Arc::new(RestoreEventHandler)
            as std::sync::Arc<dyn crate::events::PlatformEventHandler>,
    ));
    manager
        .load_from_persistor()
        .await
        .expect("the restored wallet must hydrate");

    (manager, wallet_id)
}

/// The defect: `discover` folds each identity in as it finds it —
/// `add_identity` inserts it and installs its public keys in memory —
/// before the persist that can still fail. When that failure surfaced
/// here, the branch recorded only the local-fault signal and left
/// `identity_id` unset, so the sequence exited at the no-identity guard
/// and reported a wallet with no identity while one was resident. The
/// contact sync and the contact-account drain were skipped for it.
///
/// Reproduced by driving the retry loop directly against a wallet whose
/// scan faults locally, with the identity already folded in — the exact
/// state the failing persist leaves behind.
#[tokio::test]
async fn a_local_scan_fault_still_reports_an_identity_the_scan_had_already_folded_in() {
    use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};

    let (manager, wallet_id) = manager_whose_scan_faults_locally().await;

    // What the scan had already done before its persist failed.
    {
        let persister = WalletPersister::new(wallet_id, std::sync::Arc::new(NoPlatformPersistence));
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
        info.identity_manager
            .add_identity(test_identity(1), 0, wallet_id, &persister)
            .expect("fold the identity in the way discovery does");
    }

    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet handle");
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

    assert!(
        tally.discovery_failed_locally,
        "precondition: this scan must fault locally, not go unanswered"
    );
    assert_eq!(
        tally.identity_id,
        Some(Identifier::from([1u8; 32])),
        "an identity the scan already folded in must still be reported"
    );
    assert!(
        tally.has_identity(),
        "the no-identity guard is what skips the contact sync and the drain"
    );
    assert_ne!(
        tally.status(),
        WalletStartupStatus::DiscoveryFailed,
        "a launch that HAS an identity is not a no-identity launch"
    );
}

/// The other direction, and the reason the branch re-reads local state
/// rather than assuming: with nothing folded in, the identical local fault
/// still settles as `DiscoveryFailed`. Without this the test above would
/// keep passing if the branch reported an identity unconditionally.
#[tokio::test]
async fn a_local_scan_fault_with_nothing_folded_in_is_still_a_failed_discovery() {
    let (manager, wallet_id) = manager_whose_scan_faults_locally().await;

    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet handle");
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
    assert!(
        !tally.has_identity(),
        "there is no identity to report, and none may be invented"
    );
    assert_eq!(tally.status(), WalletStartupStatus::DiscoveryFailed);
}
