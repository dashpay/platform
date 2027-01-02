use super::*;
use crate::broadcast_outcome::test_sdks;
use crate::changeset::AssetLockChangeSet;
use crate::seed_for_mnemonic;
use crate::test_support::prelude::*;
use crate::test_support::{
    test_platform_wallet_manager_on, RecordingPersister, TEST_FRENCH_MNEMONIC,
    TEST_PLATFORM_WALLET_MNEMONIC,
};
use crate::wallet::asset_lock::tracked::TrackedAssetLock;
use crate::wallet::asset_lock::{AssetLockFunding, UNKNOWN_REGISTRATION_SLOT};
use crate::wallet::identity::network::classical_new_identity_keys;
use crate::wallet::identity::network::master_key_lookup_test_support::expect_index_lookups;
use crate::wallet::identity::IdentityManager;
use crate::wallet::persister::WalletPersister;
use crate::write_evidence::{AbsentWait, WriteEvidence, WriteStep};
use crate::PaymentDelivery;
use crate::CLASSICAL_NEW_IDENTITY_KEY_COUNT;
use dash_sdk::dapi_grpc::tonic::{
    body::Body,
    codegen::{http, Service},
    transport::server::{Server, TcpIncoming},
    Status,
};
use dash_sdk::error::{ContextProviderError, StaleNodeError};
use dash_sdk::query_types::IdentityBalance;
use dash_sdk::RequestSettings;
use dashcore::Txid;
use dpp::asset_lock::reduced_asset_lock_value::AssetLockValue;
use dpp::consensus::basic::identity::IdentityAssetLockTransactionOutPointAlreadyConsumedError;
use dpp::consensus::ConsensusError;
use dpp::identity::accessors::IdentitySettersV0;
use std::convert::Infallible;
use std::future::{ready, Ready};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};
use zeroize::Zeroizing;
use AssetLockFundingType::{
    IdentityInvitation, IdentityRegistration, IdentityTopUp, IdentityTopUpNotBound,
};
use AssetLockStatus::{
    Broadcast, Built, ChainLocked, Consumed, InstantSendLocked, RecoveredFromChain,
};

#[cfg(feature = "shielded")]
mod drain;
mod list;
mod rule;

const SLOT: u32 = 3;

fn out_point() -> OutPoint {
    OutPoint::new(Txid::from([0x71u8; 32]), 1)
}

fn chain_proof() -> AssetLockProof {
    AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: 42,
        out_point: out_point(),
    })
}

fn partially_consumed() -> StoredAssetLockInfo {
    StoredAssetLockInfo::PartiallyConsumed(
        AssetLockValue::new(100, Vec::new(), 40, Vec::new(), PlatformVersion::latest()).unwrap(),
    )
}

fn wallet_seed() -> Result<Zeroizing<[u8; 64]>, PlatformWalletError> {
    seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "")
}

/// The identity the lock at [`out_point`] registers, with the wallet's keys of [`SLOT`].
fn registered_identity() -> Identity {
    let seed = wallet_seed().unwrap();
    let keys = classical_new_identity_keys(
        &seed,
        Network::Testnet,
        SLOT,
        CLASSICAL_NEW_IDENTITY_KEY_COUNT,
    )
    .unwrap()
    .into_iter()
    .map(|key| (key.key.id(), key.key))
    .collect();
    fixtures::identity(identity_id_of(&out_point()), keys)
}

/// An identity other than the one the lock at [`out_point`] registers.
fn another_identity() -> Identity {
    fixtures::identity(Identifier::from([0x55; 32]), Default::default())
}

fn other_out_point(tag: u8) -> OutPoint {
    OutPoint::new(Txid::from([tag; 32]), 0)
}

fn mock_sdk() -> dash_sdk::Sdk {
    dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap()
}

/// What Platform answers; a read given no answer here fails.
#[derive(Default)]
struct Platform {
    outpoint: Option<StoredAssetLockInfo>,
    identity: Option<Option<Identity>>,
    outpoint_height: u64,
    identity_height: u64,
}

impl Platform {
    fn proving(state: StoredAssetLockInfo) -> Self {
        Self {
            outpoint: Some(state),
            ..Self::default()
        }
    }

    fn with_identity(mut self, identity: Option<Identity>) -> Self {
        self.identity = Some(identity);
        self
    }

    async fn sdk(self) -> dash_sdk::Sdk {
        let mut sdk = mock_sdk();
        if let Some(state) = self.outpoint {
            sdk.mock()
                .expect_fetch(out_point(), Some(state))
                .await
                .unwrap();
        }
        if let Some(identity) = self.identity {
            sdk.mock()
                .expect_fetch(identity_id_of(&out_point()), identity)
                .await
                .unwrap();
        }
        sdk.mock()
            .set_response_height_of::<StoredAssetLockInfo>(self.outpoint_height)
            .set_response_height_of::<Identity>(self.identity_height);
        sdk
    }
}

/// A wallet tracking one lock at [`out_point`].
struct Tracking {
    manager: Arc<PlatformWalletManager<RecordingPersister>>,
    wallet: Arc<PlatformWallet>,
    persister: Arc<RecordingPersister>,
    /// The slot [`Self::reconcile`] resumes at.
    resumed_at: u32,
}

impl Tracking {
    async fn lock(
        platform: Platform,
        funding_type: AssetLockFundingType,
        status: AssetLockStatus,
    ) -> Self {
        Self::lock_on(platform.sdk().await, funding_type, status).await
    }

    async fn lock_on(
        sdk: dash_sdk::Sdk,
        funding_type: AssetLockFundingType,
        status: AssetLockStatus,
    ) -> Self {
        let persister =
            RecordingPersister::new().attesting(PersistenceCapabilities::ASSET_LOCK_RECONCILIATION);
        Self::lock_in(sdk, persister, funding_type, status).await
    }

    async fn lock_in(
        sdk: dash_sdk::Sdk,
        persister: RecordingPersister,
        funding_type: AssetLockFundingType,
        status: AssetLockStatus,
    ) -> Self {
        let persister = Arc::new(persister);
        let (manager, wallet_id) =
            test_platform_wallet_manager_on(sdk, Arc::clone(&persister)).await;
        let wallet = manager.registered_wallet(&wallet_id).await;
        let tracking = Self {
            manager,
            wallet,
            persister,
            resumed_at: SLOT,
        };
        let proof = matches!(status, InstantSendLocked | ChainLocked | RecoveredFromChain)
            .then(chain_proof);
        tracking
            .put_row(TrackedAssetLock {
                platform_address_recipients: None,
                operation_id: None,
                out_point: out_point(),
                transaction: fixtures::transaction(3, vec![], vec![]),
                account_index: 0,
                funding_type,
                identity_index: SLOT,
                amount: 1_000_000,
                status,
                proof,
                shielded_recipient: None,
                identity_recipient: None,
                minimum_recipient_credits: None,
            })
            .await;
        tracking
    }

    async fn put_row(&self, row: TrackedAssetLock) {
        let mut wallets = self.wallet.wallet_manager().write().await;
        wallets
            .info_mut(&self.wallet.wallet_id())
            .tracked_asset_locks
            .insert(row.out_point, row);
    }

    /// A node answers the resume of the lock that it is used, without a proof.
    async fn report_used(&self) {
        let told = self.resume_answered_used().await;
        assert!(
            matches!(told, Err(PlatformWalletError::AssetLockAlreadyConsumed(lock)) if lock == out_point()),
            "{told:?}"
        );
        assert_eq!(self.row().await.status, RecoveredFromChain);
    }

    /// What a resume of the lock returns when a node answers that it is used.
    async fn resume_answered_used(&self) -> Result<(), PlatformWalletError> {
        let used = out_point();
        let report = IdentityAssetLockTransactionOutPointAlreadyConsumedError::new(
            used.txid,
            used.vout as usize,
        );
        self.wallet
            .identity()
            .asset_locks
            .reconcile_asset_lock_submit_result::<()>(
                Err(dash_sdk::Error::Protocol(
                    ConsensusError::from(report).into(),
                )),
                &used,
                &chain_proof(),
                None,
            )
            .await
    }

    /// Load the wallet again, with the row of its lock as it is.
    async fn load_again(&mut self) {
        let row = self.row().await;
        self.manager
            .remove_wallet(&self.wallet.wallet_id())
            .await
            .unwrap();
        self.wallet = self
            .manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &wallet_seed().unwrap(),
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .unwrap();
        self.put_row(row).await;
    }

    fn persister_of_the_wallet(&self) -> WalletPersister {
        self.wallet.identity().persister.clone()
    }

    async fn record_slot(&self, identity_index: u32) {
        let mut row = self.row().await;
        row.identity_index = identity_index;
        self.put_row(row).await;
    }

    async fn listed(&self) -> Vec<UnfinishedLock> {
        self.wallet.identity().unfinished_locks().await.unwrap()
    }

    /// Track a second lock like the one at [`out_point`], for which Platform answers `state`, or
    /// gives no answer.
    async fn also_track(&self, out_point: OutPoint, state: Option<StoredAssetLockInfo>) {
        let mut row = self.row().await;
        row.out_point = out_point;
        self.put_row(row).await;
        if let Some(state) = state {
            let mut sdk = self.wallet.sdk().clone();
            sdk.mock()
                .expect_fetch(out_point, Some(state))
                .await
                .unwrap();
        }
    }

    async fn row(&self) -> TrackedAssetLock {
        let wallets = self.wallet.wallet_manager().read().await;
        wallets.info(&self.wallet.wallet_id()).tracked_asset_locks[&out_point()].clone()
    }

    async fn try_reconcile(&self) -> WalletResult<LockReconciliation> {
        self.wallet
            .identity()
            .reconcile_unfinished_lock(&out_point(), Some((self.resumed_at, &wallet_seed)))
            .await
    }

    async fn reconcile(&self) -> LockReconciliation {
        self.try_reconcile().await.unwrap()
    }

    /// [`Self::reconcile`] of a registration lock whose outpoint read gave `read`.
    async fn settle(&self, read: OutpointRead) -> LockReconciliation {
        self.wallet
            .identity()
            .settle_registration_lock(&out_point(), Some(SLOT), read, Some((SLOT, &wallet_seed)))
            .await
            .unwrap()
    }

    /// [`Self::settle`] without the wallet's seed, as a refresh does it.
    async fn settle_without_seed(&self, read: OutpointRead) -> LockReconciliation {
        self.wallet
            .identity()
            .settle_registration_lock(&out_point(), Some(SLOT), read, None)
            .await
            .unwrap()
    }

    /// Hold `identity` at [`SLOT`], in memory only.
    async fn hold(&self, identity: Identity) {
        self.hold_at(identity, SLOT).await;
    }

    async fn hold_at(&self, identity: Identity, slot: u32) {
        let mut wallets = self.wallet.wallet_manager().write().await;
        wallets
            .info_mut(&self.wallet.wallet_id())
            .identity_manager
            .add_identity_unstored(identity, slot, self.wallet.wallet_id())
            .unwrap();
    }

    /// The slot in the breadcrumb of each key the store committed.
    fn committed_key_slots(&self) -> Vec<Option<u32>> {
        self.persister
            .committed(&self.wallet.wallet_id())
            .iter()
            .filter_map(|changes| changes.identity_keys.as_ref())
            .flat_map(|keys| keys.upserts.values())
            .map(|key| {
                key.derivation_indices
                    .as_ref()
                    .map(|indices| indices.identity_index)
            })
            .collect()
    }

    /// Hold the identities a restart finds: what the store committed of them.
    async fn restart_identities(&self) {
        let wallet_id = self.wallet.wallet_id();
        let mut restored = IdentityManager::new();
        for changes in self.persister.committed(&wallet_id) {
            for entry in changes.identities.into_iter().flat_map(|c| c.identities) {
                restored.apply_identity_entry(entry.1);
            }
            for entry in changes.identity_keys.into_iter().flat_map(|c| c.upserts) {
                restored.apply_identity_key_entry(entry.1, Network::Testnet);
            }
        }
        let mut wallets = self.wallet.wallet_manager().write().await;
        wallets.info_mut(&wallet_id).identity_manager = restored;
    }

    async fn held_at_the_slot(&self) -> Option<Identifier> {
        let wallets = self.wallet.wallet_manager().read().await;
        wallets
            .info(&self.wallet.wallet_id())
            .identity_manager
            .identity_id_at_index(&self.wallet.wallet_id(), SLOT)
    }

    /// The statuses the store committed for the lock, in order.
    fn committed_statuses(&self) -> Vec<AssetLockStatus> {
        self.persister
            .committed(&self.wallet.wallet_id())
            .iter()
            .filter_map(|changes| changes.asset_locks.as_ref())
            .filter_map(|locks| locks.asset_locks.get(&out_point()))
            .map(|lock| lock.status.clone())
            .collect()
    }
}

fn adopted() -> LockReconciliation {
    LockReconciliation::Consumed {
        identity: Some(RegisteredAtSlot {
            identity: registered_identity(),
            identity_index: SLOT,
        }),
    }
}

const USED_BY_NO_IDENTITY: LockReconciliation = LockReconciliation::Consumed { identity: None };

#[tokio::test]
async fn should_mark_a_row_consumed_when_its_outpoint_is_proved_fully_consumed() {
    for status in [
        Built,
        Broadcast,
        InstantSendLocked,
        ChainLocked,
        RecoveredFromChain,
    ] {
        for funding_type in [IdentityTopUp, IdentityTopUpNotBound, IdentityInvitation] {
            let tracking = Tracking::lock(
                Platform::proving(StoredAssetLockInfo::FullyConsumed),
                funding_type,
                status.clone(),
            )
            .await;

            assert_eq!(tracking.reconcile().await, USED_BY_NO_IDENTITY);

            let row = tracking.row().await;
            assert_eq!(row.status, Consumed, "{status:?} {funding_type:?}");
            assert_eq!(row.proof, None);
            assert_eq!(tracking.committed_statuses(), [Consumed]);
        }
    }
}

#[tokio::test]
async fn should_leave_a_proved_row_as_it_is_when_its_outpoint_holds_value() {
    for state in [StoredAssetLockInfo::NotPresent, partially_consumed()] {
        for funding_type in [IdentityRegistration, IdentityTopUp] {
            let tracking =
                Tracking::lock(Platform::proving(state.clone()), funding_type, ChainLocked).await;
            let before = tracking.row().await;

            assert_eq!(tracking.reconcile().await, LockReconciliation::Unconsumed);

            let after = tracking.row().await;
            assert_eq!((after.status, after.proof), (before.status, before.proof));
            assert!(tracking.committed_statuses().is_empty());
        }
    }
}

#[tokio::test]
async fn should_durably_move_a_recovered_row_back_to_chain_locked_when_its_outpoint_holds_value() {
    for state in [StoredAssetLockInfo::NotPresent, partially_consumed()] {
        let tracking = Tracking::lock(
            Platform::proving(state),
            IdentityRegistration,
            RecoveredFromChain,
        )
        .await;

        assert_eq!(tracking.reconcile().await, LockReconciliation::Unconsumed);

        let row = tracking.row().await;
        assert_eq!(row.status, ChainLocked);
        assert_eq!(row.proof, Some(chain_proof()));
        assert_eq!(tracking.committed_statuses(), [ChainLocked]);
    }
}

#[tokio::test]
async fn should_leave_a_recovered_row_that_holds_no_chain_proof_as_it_is() {
    let tracking = Tracking::lock(
        Platform::proving(StoredAssetLockInfo::NotPresent),
        IdentityTopUp,
        RecoveredFromChain,
    )
    .await;
    let mut row = tracking.row().await;
    row.proof = None;
    tracking.put_row(row).await;

    assert_eq!(tracking.reconcile().await, LockReconciliation::Unconsumed);

    assert_eq!(tracking.row().await.status, RecoveredFromChain);
}

#[tokio::test]
async fn should_not_complete_a_wallet_drain_from_its_outpoint() {
    let tracking = Tracking::lock(
        Platform::proving(StoredAssetLockInfo::FullyConsumed),
        IdentityTopUp,
        ChainLocked,
    )
    .await;
    let mut row = tracking.row().await;
    row.operation_id = Some([7; 16]);
    tracking.put_row(row).await;

    assert_eq!(tracking.reconcile().await, USED_BY_NO_IDENTITY);

    assert_eq!(tracking.row().await.status, ChainLocked);
}

#[tokio::test]
async fn should_adopt_the_identity_of_a_proved_consumed_registration_lock() {
    let tracking = Tracking::lock(
        Platform::proving(StoredAssetLockInfo::FullyConsumed)
            .with_identity(Some(registered_identity())),
        IdentityRegistration,
        ChainLocked,
    )
    .await;

    assert_eq!(tracking.reconcile().await, adopted());

    assert_eq!(
        tracking.held_at_the_slot().await,
        Some(registered_identity().id())
    );
    assert_eq!(tracking.row().await.status, Consumed);
    // The identity is on disk before the row is: a crash in between leaves the row to reconcile.
    let committed = tracking.persister.committed(&tracking.wallet.wallet_id());
    let identity_at = committed
        .iter()
        .position(|changes| changes.identity_keys.is_some())
        .unwrap();
    let consumed_at = committed
        .iter()
        .position(|changes| changes.asset_locks.is_some())
        .unwrap();
    assert!(identity_at < consumed_at);
    let keys = &committed[identity_at]
        .identity_keys
        .as_ref()
        .unwrap()
        .upserts;
    assert_eq!(keys.len(), registered_identity().public_keys().len());
    assert!(keys.values().all(|key| {
        key.derivation_indices
            .as_ref()
            .is_some_and(|indices| indices.identity_index == SLOT)
    }));
}

#[tokio::test]
async fn should_store_a_refused_status_once_the_backend_takes_it() {
    let tracking = Tracking::lock(
        Platform::proving(StoredAssetLockInfo::FullyConsumed),
        IdentityTopUp,
        ChainLocked,
    )
    .await;
    tracking
        .persister
        .fail_next_store(PersistenceErrorKind::Transient);

    assert_eq!(tracking.reconcile().await, USED_BY_NO_IDENTITY);

    assert_eq!(tracking.row().await.status, Consumed);
    assert!(tracking.committed_statuses().is_empty());

    tracking.wallet.flush_persist().unwrap();
    assert_eq!(tracking.committed_statuses(), [Consumed]);
}

/// A lock rebuilt from the chain, which does not say which slot it paid for, resumed at slot 0.
async fn rebuilt_from_the_chain(platform: Platform) -> Tracking {
    let mut tracking = Tracking::lock(platform, IdentityRegistration, RecoveredFromChain).await;
    tracking.record_slot(UNKNOWN_REGISTRATION_SLOT).await;
    tracking.resumed_at = 0;
    tracking
}

#[tokio::test]
async fn should_not_adopt_an_identity_at_a_slot_that_derives_none_of_its_keys() {
    let tracking = rebuilt_from_the_chain(
        Platform::proving(StoredAssetLockInfo::FullyConsumed)
            .with_identity(Some(registered_identity())),
    )
    .await;

    assert_eq!(tracking.reconcile().await, USED_BY_NO_IDENTITY);

    let wallets = tracking.wallet.wallet_manager().read().await;
    let manager = &wallets.info(&tracking.wallet.wallet_id()).identity_manager;
    assert!(manager.is_empty());
    drop(wallets);
    assert_eq!(tracking.row().await.status, Consumed);
}

#[tokio::test]
async fn should_return_an_identity_the_wallet_holds_at_another_slot_than_the_locks() {
    let tracking = rebuilt_from_the_chain(
        Platform::proving(StoredAssetLockInfo::FullyConsumed)
            .with_identity(Some(registered_identity())),
    )
    .await;
    tracking.hold(registered_identity()).await;

    assert_eq!(tracking.reconcile().await, adopted());

    assert_eq!(
        tracking.held_at_the_slot().await,
        Some(registered_identity().id())
    );
    assert_eq!(tracking.row().await.status, Consumed);
    assert!(tracking
        .committed_key_slots()
        .iter()
        .all(|slot| *slot == Some(SLOT)));
}

#[tokio::test]
async fn should_move_an_observed_identity_into_the_slot_its_lock_paid_for() {
    let tracking = Tracking::lock(
        Platform::proving(StoredAssetLockInfo::FullyConsumed)
            .with_identity(Some(registered_identity())),
        IdentityRegistration,
        ChainLocked,
    )
    .await;
    let wallet_id = tracking.wallet.wallet_id();
    {
        let mut wallets = tracking.wallet.wallet_manager().write().await;
        wallets
            .info_mut(&wallet_id)
            .identity_manager
            .add_out_of_wallet_identity(
                registered_identity(),
                &WalletPersister::new(wallet_id, tracking.persister.clone()),
            )
            .unwrap();
    }

    assert_eq!(tracking.reconcile().await, adopted());

    let identity_id = registered_identity().id();
    let wallets = tracking.wallet.wallet_manager().read().await;
    let manager = &wallets.info(&wallet_id).identity_manager;
    assert!(manager.wallet_identity(&wallet_id, &identity_id).is_some());
    assert_eq!(manager.identity_index(&identity_id), Some(SLOT));
    assert_eq!(manager.identity_count(), 1);
    let stored = tracking
        .persister
        .committed(&wallet_id)
        .iter()
        .filter_map(|changes| changes.identities.as_ref())
        .filter_map(|identities| identities.identities.get(&identity_id))
        .map(|entry| (entry.wallet_id, entry.identity_index))
        .next_back();
    assert_eq!(stored, Some((Some(wallet_id), Some(SLOT))));
}

#[tokio::test]
async fn should_store_every_key_it_holds_when_a_node_answers_with_an_older_identity() {
    let mut older = registered_identity();
    let mut keys = older.public_keys().clone();
    keys.pop_last().unwrap();
    older.set_public_keys(keys);
    let mut newer = registered_identity();
    newer.set_revision(older.revision() + 1);
    let tracking = Tracking::lock(
        Platform::proving(StoredAssetLockInfo::FullyConsumed).with_identity(Some(older)),
        IdentityRegistration,
        ChainLocked,
    )
    .await;
    // An adoption that the store refused leaves this in memory only.
    tracking.hold(newer.clone()).await;

    assert_eq!(
        tracking.reconcile().await,
        LockReconciliation::Consumed {
            identity: Some(RegisteredAtSlot {
                identity: newer.clone(),
                identity_index: SLOT,
            })
        }
    );

    assert_eq!(
        tracking.committed_key_slots(),
        vec![Some(SLOT); newer.public_keys().len()]
    );
}

#[tokio::test]
async fn should_change_nothing_when_the_seed_given_is_unreadable_or_another_wallets() {
    let unreadable = || Err(PlatformWalletError::KeyDerivation("cancelled".to_string()));
    let another_wallets = || seed_for_mnemonic(TEST_FRENCH_MNEMONIC, "");
    let seeds: [IdentityKeySeedResolver<'_>; 2] = [&unreadable, &another_wallets];
    for seed in seeds {
        let tracking = Tracking::lock(
            Platform::proving(StoredAssetLockInfo::FullyConsumed)
                .with_identity(Some(registered_identity())),
            IdentityRegistration,
            ChainLocked,
        )
        .await;

        let error = tracking
            .wallet
            .identity()
            .reconcile_unfinished_lock(&out_point(), Some((SLOT, seed)))
            .await
            .unwrap_err();

        assert_matches!(
            error,
            PlatformWalletError::KeyDerivation(_) | PlatformWalletError::SeedMismatch { .. }
        );
        assert_eq!(tracking.held_at_the_slot().await, None);
        assert_eq!(tracking.row().await.status, ChainLocked);
    }
}

#[tokio::test]
async fn should_leave_the_lock_unconsumed_until_its_identity_is_stored() {
    for refusal in [PersistenceErrorKind::Fatal, PersistenceErrorKind::Transient] {
        let tracking = Tracking::lock(
            Platform::proving(StoredAssetLockInfo::FullyConsumed)
                .with_identity(Some(registered_identity())),
            IdentityRegistration,
            ChainLocked,
        )
        .await;
        tracking.persister.refuse_stores(Some(refusal));

        assert_eq!(tracking.reconcile().await, adopted());
        assert_eq!(tracking.row().await.status, ChainLocked);

        // A refresh has no seed to store the identity with, so it leaves the lock to the resume.
        tracking.persister.refuse_stores(None);
        tracking
            .wallet
            .identity()
            .refresh_unfinished_locks()
            .await
            .unwrap();
        assert_eq!(tracking.row().await.status, ChainLocked);
        assert!(tracking.committed_statuses().is_empty());

        assert_eq!(tracking.reconcile().await, adopted());
        assert_eq!(tracking.row().await.status, Consumed);
        let committed = tracking.persister.committed(&tracking.wallet.wallet_id());
        let first = |wrote: fn(&PlatformWalletChangeSet) -> bool| committed.iter().position(wrote);
        let identity = first(|changes| changes.identity_keys.is_some());
        assert!(identity.is_some() && identity < first(|changes| changes.asset_locks.is_some()));
    }
}

#[tokio::test]
async fn should_keep_the_lock_of_an_identity_a_load_or_a_scan_could_not_store() {
    let tracking = Tracking::lock(
        Platform::proving(StoredAssetLockInfo::FullyConsumed)
            .with_identity(Some(registered_identity())),
        IdentityRegistration,
        ChainLocked,
    )
    .await;
    let (wallet_id, writer) = (tracking.wallet.wallet_id(), tracking.wallet.persister());

    for (refusal, status) in [
        (Some(PersistenceErrorKind::Fatal), ChainLocked),
        (None, Consumed),
    ] {
        tracking.persister.refuse_stores(refusal);
        let stored = tracking
            .wallet
            .wallet_manager()
            .write()
            .await
            .info_mut(&wallet_id)
            .discover(&registered_identity(), SLOT, wallet_id, writer);
        assert_eq!(stored.err().and_then(|error| error.kind()), refusal);
        tracking.persister.refuse_stores(None);

        tracking
            .wallet
            .identity()
            .refresh_unfinished_locks()
            .await
            .unwrap();
        assert_eq!(tracking.row().await.status, status);
    }
    assert_eq!(tracking.committed_statuses(), [Consumed]);
}

#[tokio::test]
async fn should_keep_the_lock_after_a_restart_that_finds_its_identity_without_keys() {
    let tracking = Tracking::lock(
        Platform::proving(StoredAssetLockInfo::FullyConsumed)
            .with_identity(Some(registered_identity())),
        IdentityRegistration,
        ChainLocked,
    )
    .await;
    let (wallet_id, writer) = (tracking.wallet.wallet_id(), tracking.wallet.persister());

    // A load whose store is refused for good, then a balance refresh, which stores the row alone.
    tracking
        .persister
        .refuse_stores(Some(PersistenceErrorKind::Fatal));
    {
        let mut wallets = tracking.wallet.wallet_manager().write().await;
        let info = wallets.info_mut(&wallet_id);
        info.discover(&registered_identity(), SLOT, wallet_id, writer)
            .unwrap_err();
        tracking.persister.refuse_stores(None);
        info.managed_mut(&registered_identity().id())
            .persist_refreshed_balance(500, BlockTime::new(2, 2, 2), writer)
            .unwrap();
    }
    tracking.restart_identities().await;
    assert_eq!(
        tracking.held_at_the_slot().await,
        Some(registered_identity().id()),
        "precondition: the row was stored"
    );

    tracking
        .wallet
        .identity()
        .refresh_unfinished_locks()
        .await
        .unwrap();
    assert_eq!(tracking.row().await.status, ChainLocked);

    // The resume stores the keys, so the next restart finds the identity whole.
    tracking.reconcile().await;
    assert_eq!(tracking.row().await.status, Consumed);
    tracking.restart_identities().await;
    let wallets = tracking.wallet.wallet_manager().read().await;
    assert_eq!(
        wallets
            .info(&wallet_id)
            .managed(&registered_identity().id())
            .identity
            .public_keys(),
        registered_identity().public_keys()
    );
}

#[tokio::test]
async fn should_not_add_the_identity_over_another_one_at_its_slot() {
    let tracking = Tracking::lock(
        Platform::proving(StoredAssetLockInfo::FullyConsumed)
            .with_identity(Some(registered_identity())),
        IdentityRegistration,
        ChainLocked,
    )
    .await;
    let holder = identifier(9);
    tracking
        .hold(fixtures::identity(holder, BTreeMap::new()))
        .await;

    assert_eq!(tracking.reconcile().await, USED_BY_NO_IDENTITY);

    assert_eq!(tracking.held_at_the_slot().await, Some(holder));
    assert_eq!(tracking.row().await.status, Consumed);
}

#[tokio::test]
async fn should_consume_a_registration_lock_used_without_an_identity_only_from_a_current_answer() {
    let used_at = |identity_height| Platform {
        outpoint_height: 100,
        identity_height,
        ..Platform::proving(StoredAssetLockInfo::FullyConsumed).with_identity(None)
    };

    let current = Tracking::lock(used_at(100), IdentityRegistration, ChainLocked).await;
    assert_eq!(current.reconcile().await, USED_BY_NO_IDENTITY);
    assert_eq!(current.row().await.status, Consumed);

    let behind = Tracking::lock(used_at(99), IdentityRegistration, ChainLocked).await;
    assert_matches!(
        behind.try_reconcile().await,
        Err(PlatformWalletError::IdentityLookupFailed { .. })
    );
    assert_eq!(behind.row().await.status, ChainLocked);
}

#[tokio::test]
async fn should_leave_the_row_of_a_used_lock_when_the_read_of_its_identity_fails() {
    let tracking = Tracking::lock(
        Platform::proving(StoredAssetLockInfo::FullyConsumed),
        IdentityRegistration,
        ChainLocked,
    )
    .await;

    assert_matches!(
        tracking.try_reconcile().await,
        Err(PlatformWalletError::IdentityLookupFailed { identity_id, .. })
            if identity_id == registered_identity().id()
    );
    assert_eq!(tracking.row().await.status, ChainLocked);
}

#[tokio::test]
async fn should_leave_every_row_as_it_is_when_the_read_fails() {
    for status in [Built, Broadcast, ChainLocked, RecoveredFromChain] {
        for funding_type in [IdentityRegistration, IdentityTopUp] {
            let tracking = Tracking::lock(Platform::default(), funding_type, status.clone()).await;

            assert_eq!(tracking.reconcile().await, LockReconciliation::ReadFailed);

            assert_eq!(tracking.row().await.status, status);
            assert!(tracking.committed_statuses().is_empty());
        }
    }
}

#[tokio::test]
async fn should_leave_every_row_as_it_is_when_the_network_does_not_serve_the_read() {
    for platform in [
        || Platform::default().with_identity(None),
        // The identity's read fails too.
        Platform::default,
    ] {
        for status in [Built, Broadcast, ChainLocked, RecoveredFromChain] {
            let tracking = Tracking::lock(platform(), IdentityRegistration, status.clone()).await;

            assert_eq!(
                tracking.settle(OutpointRead::NotServed).await,
                LockReconciliation::NotServed
            );

            assert_eq!(tracking.row().await.status, status);
            assert!(tracking.committed_statuses().is_empty());
        }
    }
}

#[tokio::test]
async fn should_adopt_a_proved_identity_though_the_network_does_not_serve_the_outpoint_read() {
    let tracking = Tracking::lock(
        Platform::default().with_identity(Some(registered_identity())),
        IdentityRegistration,
        RecoveredFromChain,
    )
    .await;

    assert_eq!(tracking.settle(OutpointRead::NotServed).await, adopted());

    assert_eq!(
        tracking.held_at_the_slot().await,
        Some(registered_identity().id())
    );
    assert_eq!(tracking.row().await.status, Consumed);
    assert_eq!(tracking.committed_statuses(), [Consumed]);
}

#[tokio::test]
async fn should_ask_again_after_a_network_that_did_not_serve_the_read() {
    let tracking = Tracking::lock(
        Platform::proving(StoredAssetLockInfo::NotPresent).with_identity(None),
        IdentityRegistration,
        RecoveredFromChain,
    )
    .await;

    assert_eq!(
        tracking.settle(OutpointRead::NotServed).await,
        LockReconciliation::NotServed
    );
    assert_eq!(tracking.row().await.status, RecoveredFromChain);

    assert_eq!(tracking.reconcile().await, LockReconciliation::Unconsumed);
    assert_eq!(tracking.row().await.status, ChainLocked);
}

#[tokio::test]
async fn should_not_touch_a_consumed_row() {
    let tracking = Tracking::lock(
        Platform::proving(StoredAssetLockInfo::NotPresent),
        IdentityRegistration,
        Consumed,
    )
    .await;

    assert_eq!(tracking.reconcile().await, USED_BY_NO_IDENTITY);
    assert_eq!(tracking.row().await.status, Consumed);
    assert!(tracking.committed_statuses().is_empty());
}

#[tokio::test]
async fn should_return_the_adopted_identity_from_a_resumed_registration_and_send_nothing() {
    let tracking = Tracking::lock(
        Platform::proving(StoredAssetLockInfo::FullyConsumed)
            .with_identity(Some(registered_identity())),
        IdentityRegistration,
        // A resume would relay this row's transaction.
        Broadcast,
    )
    .await;
    let signer = crate::test_support::signing::MismatchedStoredKeys::holding_every_key();
    let core_signer = crate::test_support::fund_test_platform_wallet(
        tracking.wallet.wallet_manager(),
        &tracking.wallet.wallet_id(),
        50_000_000,
    )
    .await;

    let registered = tracking
        .wallet
        .register_identity_with_funding(
            resume(),
            SLOT,
            registered_identity().public_keys().clone(),
            &signer,
            &core_signer,
            Some(&wallet_seed),
            None,
        )
        .await
        .unwrap();

    assert_eq!(registered.value, registered_identity());
    // Nothing was sent, so there is no wait to show: the evidence says whose result this is.
    assert_eq!(
        registered.evidence,
        WriteEvidence::absent(WriteStep::IdentityCreate, AbsentWait::EarlierResultAdopted)
    );
    assert!(signer.asked().is_empty());
    assert_eq!(tracking.row().await.status, Consumed);
}

#[tokio::test]
async fn should_refuse_to_resume_a_lock_proved_used_without_an_identity_of_this_wallet() {
    for funding_type in [IdentityRegistration, IdentityTopUp] {
        let tracking = Tracking::lock(
            Platform::proving(StoredAssetLockInfo::FullyConsumed).with_identity(None),
            funding_type,
            ChainLocked,
        )
        .await;
        let signer = crate::test_support::signing::MismatchedStoredKeys::holding_every_key();
        let core_signer = crate::test_support::fund_test_platform_wallet(
            tracking.wallet.wallet_manager(),
            &tracking.wallet.wallet_id(),
            50_000_000,
        )
        .await;
        let identity = tracking.wallet.identity();

        let error = if funding_type == IdentityRegistration {
            tracking
                .wallet
                .register_identity_with_funding(
                    resume(),
                    SLOT,
                    registered_identity().public_keys().clone(),
                    &signer,
                    &core_signer,
                    Some(&wallet_seed),
                    None,
                )
                .await
                .unwrap_err()
        } else {
            let payee = fixtures::identity(identifier(5), BTreeMap::new());
            tracking.hold(payee.clone()).await;
            identity
                .top_up_identity_with_funding(&payee.id(), resume(), &core_signer, None)
                .await
                .unwrap_err()
        };

        assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::AssetLockAlreadyConsumed(used) if *used == out_point()
        );
        assert_eq!(error.held_asset_lock(), None);
        assert_eq!(tracking.row().await.status, Consumed);
    }
}

/// The error of a registration resumed from the lock, with nothing asked of the signer.
async fn refused_registration(
    tracking: &Tracking,
    key_seed: Option<IdentityKeySeedResolver<'_>>,
) -> PlatformWalletError {
    let signer = crate::test_support::signing::MismatchedStoredKeys::holding_every_key();
    let core_signer = crate::test_support::fund_test_platform_wallet(
        tracking.wallet.wallet_manager(),
        &tracking.wallet.wallet_id(),
        50_000_000,
    )
    .await;
    let error = tracking
        .wallet
        .register_identity_with_funding(
            resume(),
            SLOT,
            registered_identity().public_keys().clone(),
            &signer,
            &core_signer,
            key_seed,
            None,
        )
        .await
        .unwrap_err();
    assert!(signer.asked().is_empty());
    error
}

#[tokio::test]
async fn should_hold_a_lock_proved_used_for_another_resume_when_its_identity_could_not_be_read() {
    // A row rebuilt from the chain too, which no other failure names as held.
    for status in [Broadcast, ChainLocked, RecoveredFromChain] {
        let tracking = Tracking::lock(
            Platform::proving(StoredAssetLockInfo::FullyConsumed),
            IdentityRegistration,
            status.clone(),
        )
        .await;

        let error = refused_registration(&tracking, Some(&wallet_seed)).await;

        assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::IdentityLookupFailed { .. }
        );
        // A host offers the resume of a held lock again, and only that.
        assert_eq!(error.held_asset_lock(), Some(out_point()));
        assert_eq!(tracking.row().await.status, status);
    }
}

/// A Platform that proves the lock unused and holds no identity at [`SLOT`].
async fn platform_with_a_free_slot() -> dash_sdk::Sdk {
    let mut sdk = Platform::proving(StoredAssetLockInfo::NotPresent)
        .sdk()
        .await;
    let seed = wallet_seed().unwrap();
    expect_index_lookups(&mut sdk, &seed, Network::Testnet, SLOT, &[]).await;
    sdk
}

#[tokio::test]
async fn should_resume_a_registration_lock_whose_slot_is_not_known_at_the_slot_asked_for() {
    let mut tracking = Tracking::lock_on(
        platform_with_a_free_slot().await,
        IdentityRegistration,
        RecoveredFromChain,
    )
    .await;
    tracking.record_slot(UNKNOWN_REGISTRATION_SLOT).await;
    tracking.resumed_at = SLOT;
    // As a chain event read before the resume, and stored after it, has the row.
    let late = AssetLockChangeSet {
        asset_locks: [(out_point(), (&tracking.row().await).into())].into(),
        ..Default::default()
    };
    let seed_reads = AtomicUsize::new(0);
    let key_seed = || {
        seed_reads.fetch_add(1, Ordering::SeqCst);
        wallet_seed()
    };

    let error = refused_registration(&tracking, Some(&key_seed)).await;
    tracking
        .persister_of_the_wallet()
        .store_or_owe(PlatformWalletChangeSet {
            asset_locks: Some(late),
            ..Default::default()
        })
        .unwrap();

    // Past every check of the lock: only the fixture's transaction, which has no payload to find
    // the lock's key by, ends it.
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::AssetLockTransaction(_)
    );
    assert_eq!(seed_reads.load(Ordering::SeqCst), 1);
    assert_eq!(tracking.row().await.identity_index, SLOT);
    let stored = tracking.persister.committed(&tracking.wallet.wallet_id());
    let stored_slots: Vec<_> = stored
        .iter()
        .filter_map(|changes| changes.asset_locks.as_ref()?.asset_locks.get(&out_point()))
        .map(|lock| lock.identity_index)
        .collect();
    // The first is the repair of the row's status, before the slot is taken; the last, the late one.
    let (first, later) = stored_slots.split_first().unwrap();
    assert_eq!(*first, UNKNOWN_REGISTRATION_SLOT);
    assert!(later.len() >= 2, "{later:?}");
    assert!(later.iter().all(|slot| *slot == SLOT), "{later:?}");
}

#[tokio::test]
async fn should_not_resume_a_lock_whose_slot_could_not_be_stored() {
    let tracking = Tracking::lock_on(
        platform_with_a_free_slot().await,
        IdentityRegistration,
        ChainLocked,
    )
    .await;
    tracking.record_slot(UNKNOWN_REGISTRATION_SLOT).await;
    tracking
        .persister
        .fail_next_store(PersistenceErrorKind::Transient);

    let error = refused_registration(&tracking, Some(&wallet_seed)).await;

    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::Persistence(_)
    );
    assert_eq!(
        tracking.row().await.identity_index,
        UNKNOWN_REGISTRATION_SLOT
    );
}

#[tokio::test]
async fn should_refuse_a_lock_whose_slot_is_not_known_at_another_identitys_slot() {
    let tracking = Tracking::lock(Platform::default(), IdentityRegistration, ChainLocked).await;
    tracking.record_slot(UNKNOWN_REGISTRATION_SLOT).await;
    let other = fixtures::identity(identifier(5), BTreeMap::new());
    tracking.hold(other).await;

    let error = refused_registration(&tracking, Some(&wallet_seed)).await;

    assert_matches!(error, PlatformWalletError::InvalidParameter(_));
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(
        tracking.row().await.identity_index,
        UNKNOWN_REGISTRATION_SLOT
    );
}

#[tokio::test]
async fn should_change_nothing_when_a_registration_is_resumed_without_a_seed() {
    let tracking = Tracking::lock(
        Platform::proving(StoredAssetLockInfo::FullyConsumed)
            .with_identity(Some(registered_identity())),
        IdentityRegistration,
        ChainLocked,
    )
    .await;

    let error = refused_registration(&tracking, None).await;

    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::InvalidParameter(_)
    );
    assert_eq!(tracking.held_at_the_slot().await, None);
    assert_eq!(tracking.row().await.status, ChainLocked);
}

#[tokio::test]
async fn should_tell_a_used_top_up_lock_before_asking_for_its_recipient() {
    for funding_type in [IdentityTopUp, IdentityTopUpNotBound] {
        for (state, used) in [
            (StoredAssetLockInfo::FullyConsumed, true),
            (StoredAssetLockInfo::NotPresent, false),
        ] {
            // The bound lock's identity is not loaded; the unbound one records no recipient.
            let tracking =
                Tracking::lock(Platform::proving(state), funding_type, ChainLocked).await;
            let core_signer = crate::test_support::fund_test_platform_wallet(
                tracking.wallet.wallet_manager(),
                &tracking.wallet.wallet_id(),
                50_000_000,
            )
            .await;

            let error = tracking
                .wallet
                .identity()
                .resume_identity_top_up_to_recorded_recipient(out_point(), &core_signer, None)
                .await
                .unwrap_err();

            if used {
                assert_matches!(error, PlatformWalletError::AssetLockAlreadyConsumed(_));
                assert_eq!(tracking.row().await.status, Consumed);
            } else {
                assert_matches!(
                    error,
                    PlatformWalletError::AssetLockIdentityNotLoaded { .. }
                        | PlatformWalletError::AssetLockRecipientUnknown(_)
                );
                assert_eq!(tracking.row().await.status, ChainLocked);
            }
        }
    }
}

#[tokio::test]
async fn should_hold_a_recovered_top_up_lock_for_its_identity_once_it_is_proved_unused() {
    for (platform, held, status) in [
        (
            Platform::proving(StoredAssetLockInfo::NotPresent),
            Some(out_point()),
            ChainLocked,
        ),
        // Nothing proved: Platform may have used it.
        (Platform::default(), None, RecoveredFromChain),
    ] {
        let tracking = Tracking::lock(platform, IdentityTopUp, RecoveredFromChain).await;
        let core_signer = crate::test_support::fund_test_platform_wallet(
            tracking.wallet.wallet_manager(),
            &tracking.wallet.wallet_id(),
            50_000_000,
        )
        .await;

        let error = tracking
            .wallet
            .identity()
            .resume_identity_top_up_to_recorded_recipient(out_point(), &core_signer, None)
            .await
            .unwrap_err();

        assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::AssetLockIdentityNotLoaded { .. }
        );
        assert_eq!(error.held_asset_lock(), held);
        assert_eq!(tracking.row().await.status, status);
    }
}

fn resume() -> AssetLockFunding {
    AssetLockFunding::FromExistingAssetLock {
        out_point: out_point(),
        consume_invitation_voucher: false,
    }
}

fn classify(error: dash_sdk::Error) -> OutpointRead {
    OutpointRead::of(&out_point(), Err(error))
}

fn grpc(code: Code) -> TransportError {
    TransportError::Grpc(Status::new(code, "test"))
}

fn refused(pinned: bool, cause: Option<dash_sdk::Error>) -> dash_sdk::Error {
    dash_sdk::Error::ProtocolVersionNotActive {
        method: "get_asset_lock_outpoint_info",
        required: 16,
        feature: None,
        network: 15,
        pinned,
        cause: cause.map(Box::new),
    }
}

#[test]
fn should_take_a_proved_state_with_the_heights_that_proved_it() {
    let metadata = ResponseMetadata {
        height: 12,
        core_chain_locked_height: 34,
        ..Default::default()
    };
    assert_eq!(
        OutpointRead::of(
            &out_point(),
            Ok((Some(StoredAssetLockInfo::NotPresent), metadata.clone()))
        ),
        OutpointRead::Proved {
            state: StoredAssetLockInfo::NotPresent,
            height: 12,
            core_chain_locked_height: 34,
        }
    );
    assert_eq!(
        OutpointRead::of(&out_point(), Ok((None, metadata))),
        OutpointRead::Failed
    );
}

#[test]
fn should_take_a_lasting_protocol_version_refusal_as_a_network_that_does_not_serve_the_read() {
    let no_quorum_source =
        dash_sdk::Error::ContextProviderError(ContextProviderError::Config("none".to_string()));
    for refusal in [
        refused(false, None),
        refused(true, None),
        refused(false, Some(no_quorum_source)),
    ] {
        assert_eq!(classify(refusal), OutpointRead::NotServed);
    }
}

#[test]
fn should_treat_a_transient_protocol_version_refusal_as_a_failed_read() {
    let offline = dash_sdk::Error::DapiClientError(DapiClientError::NoAvailableAddresses);
    assert_eq!(
        classify(refused(false, Some(offline))),
        OutpointRead::Failed
    );
}

/// Every wrapper a final transport error arrives in.
fn in_every_wrapper(code: Code) -> [dash_sdk::Error; 4] {
    let direct = || dash_sdk::Error::DapiClientError(DapiClientError::Transport(grpc(code)));
    let exhausted = || {
        dash_sdk::Error::DapiClientError(DapiClientError::NoAvailableAddressesToRetry(Box::new(
            grpc(code),
        )))
    };
    [
        direct(),
        exhausted(),
        dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(direct())),
        dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(exhausted())),
    ]
}

#[test]
fn should_take_a_final_unimplemented_answer_as_a_network_that_does_not_serve_the_read() {
    for error in in_every_wrapper(Code::Unimplemented) {
        assert_eq!(classify(error), OutpointRead::NotServed);
    }
}

#[test]
fn should_treat_any_other_final_answer_as_a_failed_read() {
    for code in [
        Code::Unavailable,
        Code::DeadlineExceeded,
        Code::Internal,
        Code::ResourceExhausted,
        Code::NotFound,
        Code::Unknown,
    ] {
        for error in in_every_wrapper(code) {
            assert_eq!(classify(error), OutpointRead::Failed, "{code:?}");
        }
    }
}

#[test]
fn should_treat_an_error_that_is_no_answer_as_a_failed_read_and_never_as_a_state() {
    for error in [
        dash_sdk::Error::DapiClientError(DapiClientError::NoAvailableAddresses),
        dash_sdk::Error::StaleNode(StaleNodeError::BehindProtocolUpgrade {
            required: 16,
            signed: 15,
        }),
        dash_sdk::Error::InvalidProvedResponse("no proof".to_string()),
        dash_sdk::Error::Config("proofs are off".to_string()),
        // Never read from the text.
        dash_sdk::Error::Generic("Unimplemented".to_string()),
    ] {
        assert_eq!(classify(error), OutpointRead::Failed);
    }
}

/// A node that knows none of the methods it is asked for.
#[derive(Clone)]
struct NodeWithoutTheMethod;

impl Service<http::Request<Body>> for NodeWithoutTheMethod {
    type Response = http::Response<Body>;
    type Error = Infallible;
    type Future = Ready<Result<Self::Response, Infallible>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, _: http::Request<Body>) -> Self::Future {
        ready(Ok(
            Status::unimplemented("no such method").into_http::<Body>()
        ))
    }
}

async fn sdk_over_nodes_without_the_method(nodes: usize) -> dash_sdk::Sdk {
    let mut addresses = Vec::new();
    for _ in 0..nodes {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        addresses.push(address.parse::<dash_sdk::sdk::Address>().unwrap());
        tokio::spawn(
            Server::builder()
                .serve_with_incoming(NodeWithoutTheMethod, TcpIncoming::from(listener)),
        );
    }
    test_sdks::sdk(addresses.into_iter().collect())
}

/// The shape in which `Unimplemented` ends a read over real connections. The read of an identity's
/// balance stands in for the outpoint's: the SDK sends the latter only once a verified answer showed
/// protocol version 16, which these nodes cannot give, and both take the same path from there.
#[tokio::test]
async fn should_know_the_shape_an_unimplemented_method_reaches_the_wallet_in() {
    for (nodes, retries) in [(1, 3), (2, 3), (5, 1), (3, 0)] {
        let sdk = sdk_over_nodes_without_the_method(nodes).await;
        let error = IdentityBalance::fetch_with_metadata(
            &sdk,
            identifier(1),
            Some(RequestSettings {
                retries: Some(retries),
                ..Default::default()
            }),
        )
        .await
        .unwrap_err();

        // The addresses ran out first, or the retries did.
        if nodes <= retries {
            assert_matches!(
                &error,
                dash_sdk::Error::DapiClientError(DapiClientError::NoAvailableAddressesToRetry(_))
            );
        } else {
            assert_matches!(
                &error,
                dash_sdk::Error::DapiClientError(DapiClientError::Transport(_))
            );
        }
        assert_eq!(classify(error), OutpointRead::NotServed);
    }
}

#[tokio::test]
async fn should_treat_nodes_that_cannot_show_the_networks_version_as_a_failed_read() {
    let sdk = sdk_over_nodes_without_the_method(1).await;
    let answer = StoredAssetLockInfo::fetch_with_metadata(&sdk, out_point(), None).await;
    assert_matches!(
        &answer,
        Err(dash_sdk::Error::ProtocolVersionNotActive { cause: Some(_), .. })
    );
    assert_eq!(OutpointRead::of(&out_point(), answer), OutpointRead::Failed);
}
