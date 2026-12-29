//! An invitation's entry is stored with its lock's `Built` row and key index, before the send, and
//! leaves the store only with that row.

use super::*;
use crate::changeset::{InvitationEntry, InvitationStatus, PersistenceErrorKind};
use crate::wallet::asset_lock::build::{funding_index_from_path, InvitationTerms};
use crate::wallet::asset_lock::sync::reconstruction::{
    reconstruct_tracked_asset_locks, remove_tracked_asset_locks_for_swept,
};
use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

const AMOUNT: u64 = 1_000_000;

const TERMS: InvitationTerms = InvitationTerms {
    expiry_unix: 1_800_000_000,
    created_at_secs: 1_700_000_000,
    has_inviter: true,
};

impl CapturingPersistence {
    /// The invitations a restart would find: each changeset's records, then its removals.
    fn invitations_on_disk(&self) -> Vec<InvitationEntry> {
        let mut entries = BTreeMap::new();
        for changes in self
            .stored
            .lock()
            .unwrap()
            .iter()
            .filter_map(|cs| cs.invitations.as_ref())
        {
            entries.extend(changes.invitations.clone());
            for removed in &changes.removed {
                entries.remove(removed);
            }
        }
        entries.into_values().collect()
    }
}

async fn fund_invitation<B: TransactionBroadcaster>(
    manager: &AssetLockManager<B>,
    signer: &WalletSigner,
) -> WalletResult<(DerivationPath, OutPoint)> {
    let generation = Arc::clone(manager.core.generation());
    let held = generation.payment_guard().await;
    manager
        .broadcast_invitation_lock_holding_gate(
            AMOUNT,
            0,
            TERMS,
            signer,
            HeldLifecycleGate::new(&generation, &held),
        )
        .await
}

fn entry_of(out_point: OutPoint, funding_index: u32) -> InvitationEntry {
    InvitationEntry {
        out_point,
        funding_index,
        amount_duffs: AMOUNT,
        expiry_unix: TERMS.expiry_unix,
        created_at_secs: TERMS.created_at_secs,
        has_inviter: TERMS.has_inviter,
        status: InvitationStatus::Created,
    }
}

async fn only_tracked_lock<B: TransactionBroadcaster>(
    manager: &AssetLockManager<B>,
) -> TrackedAssetLock {
    let mut locks = manager.list_tracked_locks().await;
    assert_eq!(locks.len(), 1, "{locks:?}");
    locks.remove(0)
}

/// A crash at the send leaves the voucher, the way to its key and the entry that lists it, or none
/// of them.
#[tokio::test]
async fn should_store_the_entry_the_row_and_the_key_index_in_one_write_before_the_broadcast() {
    let persistence = Arc::new(CapturingPersistence::default());
    let broadcaster = Arc::new(DiskAtSendBroadcaster {
        persistence: Arc::clone(&persistence),
        rows_at_send: Mutex::default(),
    });
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;

    let (path, out_point) = fund_invitation(&manager, &signer).await.unwrap();

    assert_eq!(
        *broadcaster.rows_at_send.lock().unwrap(),
        [(out_point, vec![out_point])],
        "the row was on disk at the send"
    );
    let stored = persistence.stored.lock().unwrap();
    let write = stored
        .iter()
        .find(|cs| {
            cs.asset_locks
                .as_ref()
                .is_some_and(|locks| locks.asset_locks.contains_key(&out_point))
        })
        .unwrap();
    assert_eq!(
        write.asset_locks.as_ref().unwrap().asset_locks[&out_point].status,
        AssetLockStatus::Built
    );
    assert_eq!(
        write.invitations.as_ref().unwrap().invitations,
        BTreeMap::from([(out_point, entry_of(out_point, 0))])
    );
    assert!(write
        .account_address_pools
        .iter()
        .filter(|pool| pool.account_type == AccountType::IdentityInvitation)
        .flat_map(|pool| &pool.addresses)
        .any(|address| address.path == path && address.is_used()));
}

/// The broadcast of an invitation that may have gone out used to end before its entry was written,
/// leaving a funded voucher no screen lists.
#[tokio::test]
async fn should_keep_the_entry_and_the_row_when_the_broadcast_may_have_been_sent() {
    let (manager, signer, persistence) =
        funded_asset_lock_manager(Arc::new(AlwaysMaybeSentBroadcaster)).await;

    let error = fund_invitation(&manager, &signer).await.unwrap_err();

    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::TransactionBroadcastUnconfirmed(_)
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    let lock = only_tracked_lock(&manager).await;
    assert_eq!(lock.status, AssetLockStatus::Built);
    assert_eq!(persistence.rows_on_disk(), [lock.out_point]);
    assert_eq!(
        persistence.invitations_on_disk(),
        [entry_of(lock.out_point, 0)]
    );
    assert!(
        persistence.released.lock().unwrap().is_empty(),
        "the voucher may be out, so its key index is never used again"
    );
}

/// A lock that certainly never went out leaves nothing: no row a restart would send, no entry for
/// a voucher that does not exist, no coin or key index held.
#[tokio::test]
async fn should_leave_neither_the_row_nor_the_entry_after_a_certain_rejection() {
    let broadcaster = Arc::new(crate::test_support::RejectFirstBroadcaster::new());
    let (manager, signer, persistence) = funded_asset_lock_manager(broadcaster).await;

    let error = fund_invitation(&manager, &signer).await.unwrap_err();

    assert_matches!(error, PlatformWalletError::TransactionBroadcast(_));
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(manager.list_tracked_locks().await.is_empty());
    assert!(persistence.rows_on_disk().is_empty());
    assert!(persistence.invitations_on_disk().is_empty());
    {
        let stored = persistence.stored.lock().unwrap();
        let removal = stored
            .iter()
            .find(|cs| {
                cs.asset_locks
                    .as_ref()
                    .is_some_and(|locks| !locks.removed.is_empty())
            })
            .unwrap();
        assert_eq!(
            removal.invitations.as_ref().unwrap().removed,
            removal.asset_locks.as_ref().unwrap().removed,
            "one write removes both"
        );
    }
    assert_eq!(persistence.released.lock().unwrap().len(), 1);

    let (_, out_point) = fund_invitation(&manager, &signer)
        .await
        .expect("the rejected lock gave its coins back");
    assert_eq!(
        persistence.invitations_on_disk(),
        [entry_of(out_point, 0)],
        "and its key index, which no link ever carried"
    );
}

#[tokio::test]
async fn should_send_no_invitation_whose_write_the_store_refuses() {
    for transient in [false, true] {
        let persistence = Arc::new(CapturingPersistence {
            fail_lock_store: std::sync::atomic::AtomicBool::new(true),
            lock_store_failure_is_transient: std::sync::atomic::AtomicBool::new(transient),
            ..Default::default()
        });
        let broadcaster = Arc::new(CountingOkBroadcaster::default());
        let (manager, signer) = funded_asset_lock_manager_with_persistence(
            Arc::clone(&broadcaster),
            Arc::clone(&persistence),
        )
        .await;

        let error = fund_invitation(&manager, &signer).await.unwrap_err();

        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert_matches!(
            error,
            PlatformWalletError::AssetLockAbandonedBeforeSend { retryable, .. }
                if retryable == transient
        );
        assert_eq!(broadcaster.calls(), 0);
        assert!(manager.list_tracked_locks().await.is_empty());
        assert!(persistence.rows_on_disk().is_empty());
        assert!(persistence.invitations_on_disk().is_empty());

        persistence.fail_lock_store.store(false, Ordering::SeqCst);
        let (_, out_point) = fund_invitation(&manager, &signer)
            .await
            .expect("the refused build released its coins");
        assert_eq!(
            persistence.invitations_on_disk(),
            [entry_of(out_point, 0)],
            "and its key index"
        );
    }
}

/// The write may have landed and its removal was refused: a restart may send the lock, so the
/// entry that lists it stays with the row and the outcome is unknown.
#[tokio::test]
async fn should_keep_the_entry_of_an_unsent_invitation_whose_row_may_survive() {
    let persistence = Arc::new(CapturingPersistence {
        lock_store_fails_after_writing: Some(PersistenceErrorKind::Fatal),
        fail_remove_store: true,
        ..Default::default()
    });
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;

    let error = fund_invitation(&manager, &signer).await.unwrap_err();

    assert_matches!(
        error,
        PlatformWalletError::TransactionBroadcastUnconfirmed(_)
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(broadcaster.calls(), 0);
    let rows = persistence.rows_on_disk();
    assert_eq!(rows.len(), 1);
    assert_eq!(persistence.invitations_on_disk(), [entry_of(rows[0], 0)]);
    assert!(persistence.released.lock().unwrap().is_empty());
}

/// The removal after a rejection may or may not have landed, so the row is stored again to stay
/// resumable, and its entry with it.
#[tokio::test]
async fn should_put_the_entry_back_with_the_row_when_the_removal_may_not_have_landed() {
    let persistence = Arc::new(CapturingPersistence {
        fail_remove_store: true,
        ..Default::default()
    });
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::new(AlwaysRejectedBroadcaster),
        Arc::clone(&persistence),
    )
    .await;

    let error = fund_invitation(&manager, &signer).await.unwrap_err();

    assert_matches!(
        &error,
        PlatformWalletError::TransactionBroadcastUnconfirmed(message)
            if message.contains("invitation row") && message.contains("the row is kept")
    );
    let lock = only_tracked_lock(&manager).await;
    assert_eq!(lock.status, AssetLockStatus::Built);
    let stored = persistence.stored.lock().unwrap();
    let put_back = stored.last().unwrap();
    assert!(put_back
        .asset_locks
        .as_ref()
        .unwrap()
        .asset_locks
        .contains_key(&lock.out_point));
    assert_eq!(
        put_back.invitations.as_ref().unwrap().invitations,
        BTreeMap::from([(lock.out_point, entry_of(lock.out_point, 0))])
    );
    assert!(persistence.released.lock().unwrap().is_empty());
}

/// The process dies with the lock written and its send not answered. The next start finds the
/// `Built` lock, which it sends, and the entry it is reclaimed from.
#[tokio::test]
async fn should_find_the_entry_and_a_built_row_after_a_kill_before_the_broadcast_returned() {
    let (wallet_manager, wallet_id, _generation, signer) = fixtures::funded_bip44().await;
    let entered = Arc::new(tokio::sync::Barrier::new(2));
    let (manager, persistence) = asset_lock_manager_over(
        wallet_manager,
        wallet_id,
        Arc::new(GatedBroadcaster {
            entered: Arc::clone(&entered),
            release: Arc::new(tokio::sync::Barrier::new(2)),
        }),
    );
    {
        let funding = fund_invitation(&manager, &signer);
        tokio::pin!(funding);
        tokio::select! {
            result = &mut funding => panic!("the send does not return: {result:?}"),
            _ = entered.wait() => {}
        }
    }

    persistence
        .restore_stored_locks
        .store(true, Ordering::SeqCst);
    let restored = persistence.load().unwrap();

    let locks: Vec<_> = restored.wallets[&wallet_id]
        .unused_asset_locks
        .values()
        .flat_map(|locks| locks.values())
        .collect();
    let [lock] = locks.as_slice() else {
        panic!("one lock is loaded: {locks:?}");
    };
    assert_eq!(lock.status, AssetLockStatus::Built);
    assert_eq!(lock.funding_type, AssetLockFundingType::IdentityInvitation);
    assert_eq!(
        persistence.invitations_on_disk(),
        [entry_of(lock.out_point, 0)]
    );
}

/// A swept transaction can still be mined. Its ChainLock then brings the row back from the chain,
/// where nothing says what the entry held, so the sweep leaves the entry.
#[tokio::test]
async fn should_still_have_the_entry_when_a_swept_lock_is_rebuilt_after_its_chain_lock() {
    let (manager, signer, persistence) =
        funded_asset_lock_manager(Arc::new(AlwaysOkBroadcaster)).await;
    let (_, out_point) = fund_invitation(&manager, &signer).await.unwrap();
    let transaction = only_tracked_lock(&manager).await.transaction;
    let (wallet_manager, wallet_id) = (&manager.core.wallet_manager, manager.core.wallet_id);
    let store = |locks| {
        manager
            .persister
            .store(PlatformWalletChangeSet {
                asset_locks: Some(locks),
                ..Default::default()
            })
            .unwrap();
    };

    store(
        remove_tracked_asset_locks_for_swept(wallet_manager, &wallet_id, &[out_point.txid]).await,
    );
    assert!(persistence.rows_on_disk().is_empty());
    assert_eq!(persistence.invitations_on_disk(), [entry_of(out_point, 0)]);

    let mined = TransactionRecord::new(
        transaction,
        AccountType::IdentityInvitation,
        TransactionContext::InChainLockedBlock(BlockInfo::new(
            4321,
            dashcore::BlockHash::all_zeros(),
            1_650_000_000,
        )),
        TransactionType::AssetLock,
        TransactionDirection::Internal,
        vec![],
        vec![],
        0,
    );
    store(reconstruct_tracked_asset_locks(wallet_manager, &wallet_id, &[&mined]).await);

    assert_eq!(persistence.rows_on_disk(), [out_point]);
    assert_eq!(persistence.invitations_on_disk(), [entry_of(out_point, 0)]);
}

/// The generic funded-proof call does not know an invitation's terms: its lock is as durable as
/// any other that funds an identity, and has no entry.
#[tokio::test]
async fn should_store_no_entry_for_an_invitation_lock_built_without_its_terms() {
    let (manager, signer, persistence) =
        funded_asset_lock_manager(Arc::new(AlwaysMaybeSentBroadcaster)).await;

    let result = manager
        .create_funded_asset_lock_proof(
            AMOUNT,
            0,
            AssetLockFundingType::IdentityInvitation,
            0,
            &signer,
        )
        .await;

    assert!(result.is_err(), "{result:?}");
    assert_eq!(persistence.rows_on_disk().len(), 1);
    assert!(persistence.invitations_on_disk().is_empty());
}

#[test]
fn should_read_the_funding_index_from_the_end_of_the_path() {
    let hardened = |index| ChildNumber::Hardened(ChildIndex::new_const(index));
    let normal = |index| ChildNumber::Normal(ChildIndex::new_const(index));
    for (path, index) in [
        // The coin type and the funding index are not hardened in practice.
        (
            vec![hardened(9), normal(1), hardened(5), hardened(3), normal(42)],
            Some(42),
        ),
        (vec![hardened(9), hardened(3), hardened(7)], Some(7)),
        (vec![normal(3), ChildNumber::Normal256([0u8; 32])], None),
        (vec![], None),
    ] {
        let path = DerivationPath::from(path);
        assert_eq!(funding_index_from_path(&path), index, "{path}");
    }
}

/// An entry that could not name its voucher key would list a voucher nobody can hand over, so the
/// build ends before the send.
#[test]
fn should_refuse_as_not_sent_an_invitation_whose_path_ends_in_no_index() {
    let path = DerivationPath::from(vec![ChildNumber::Normal256([0u8; 32])]);

    let error = TERMS
        .entry(OutPoint::new(Txid::all_zeros(), 0), &path, AMOUNT)
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}
