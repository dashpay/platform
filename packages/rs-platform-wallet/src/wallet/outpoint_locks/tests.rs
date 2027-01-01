use crate::test_support::prelude::*;
use std::sync::Mutex;

use crate::wallet::core::core_transaction_builder;
use dashcore::{BlockHash, TxOut};
use key_wallet::Seed;
use key_wallet::{
    managed_account::transaction_record::{TransactionDirection, TransactionRecord},
    transaction_checking::TransactionType,
    wallet::{managed_wallet_info::coin_selection::SelectionStrategy, Wallet},
};

use super::*;
use crate::test_support::{
    coin_worth, funded_wallet_manager_with_outputs, masternode_registration, NoopTestEventHandler,
    RecordingPersister, WalletSigner, MASTERNODE_COLLATERAL_DUFFS,
};

const DASH: u64 = 100_000_000;

/// Records the outpoint locks of every changeset it stores.
#[derive(Default)]
struct LockRecordingPersister {
    stored: Mutex<Vec<BTreeMap<OutPoint, bool>>>,
}

impl PlatformWalletPersistence for LockRecordingPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if let Some(core) = changeset.core {
            if !core.outpoint_locks.is_empty() {
                self.stored.lock().unwrap().push(core.outpoint_locks);
            }
        }
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

fn block(height: u32) -> TransactionContext {
    TransactionContext::InChainLockedBlock(BlockInfo::new(
        height,
        BlockHash::all_zeros(),
        1_700_000_000 + height,
    ))
}

#[test]
fn should_name_the_registrations_own_output_for_a_null_collateral_txid() {
    let pro_tx_hash = [0x5A; 32];
    assert_eq!(
        named_collateral(&pro_tx_hash, ([0u8; 32], 1)),
        OutPoint::new(Txid::from_byte_array(pro_tx_hash), 1)
    );
    assert_eq!(
        named_collateral(&pro_tx_hash, ([0x11; 32], 3)),
        OutPoint::new(Txid::from_byte_array([0x11; 32]), 3)
    );
}

async fn wallet_on(
    persister: Arc<RecordingPersister>,
) -> (
    Arc<PlatformWalletManager<RecordingPersister>>,
    Arc<PlatformWallet>,
) {
    let sdk = fixtures::mock_sdk();
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        persister,
        Arc::new(NoopTestEventHandler) as _,
    ));
    let wallet = manager.seeded_wallet(Network::Testnet, &[0x4D; 64]).await;
    (manager, wallet)
}

fn some_outpoint() -> OutPoint {
    OutPoint::new(Txid::from_byte_array([0x5E; 32]), 0)
}

fn stores_of(persister: &RecordingPersister, outpoint: &OutPoint) -> usize {
    persister
        .stored_changesets()
        .iter()
        .filter(|changeset| {
            changeset
                .core
                .as_ref()
                .is_some_and(|core| core.outpoint_locks.contains_key(outpoint))
        })
        .count()
}

#[tokio::test]
async fn should_report_a_refused_lock_with_the_backends_kind() {
    for kind in [PersistenceErrorKind::Transient, PersistenceErrorKind::Fatal] {
        let persister = Arc::new(RecordingPersister::new());
        let (_manager, wallet) = wallet_on(Arc::clone(&persister)).await;
        persister.fail_next_store(kind);

        let refused = wallet.lock_outpoint(some_outpoint()).await;

        assert_matches!(
            refused,
            Err(PlatformWalletError::PersisterStore(error)) if error.kind() == Some(kind));
    }
}

#[tokio::test]
async fn should_store_the_lock_again_after_a_refused_store() {
    let persister = Arc::new(RecordingPersister::new());
    let (_manager, wallet) = wallet_on(Arc::clone(&persister)).await;
    let outpoint = some_outpoint();
    persister.fail_next_store(PersistenceErrorKind::Fatal);
    assert!(wallet.lock_outpoint(outpoint).await.is_err());

    let again = wallet.lock_outpoint(outpoint).await.unwrap();

    assert!(!again);
    assert_eq!(stores_of(&persister, &outpoint), 2);
}

#[tokio::test]
async fn should_persist_explicit_unlock_and_lock_and_spend_the_collateral_only_while_unlocked() {
    let persister = Arc::new(LockRecordingPersister::default());
    let sdk = fixtures::mock_sdk();
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&persister),
        Arc::new(NoopTestEventHandler) as _,
    ));
    let seed = [0x3C; 64];
    let wallet = manager.seeded_wallet(Network::Testnet, &seed).await;
    let signer = WalletSigner::for_wallet(
        Wallet::from_seed(
            Seed::new(seed),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .unwrap(),
    );

    let address = wallet
        .core()
        .next_receive_address_for_account(0)
        .await
        .unwrap();
    let funding = Transaction::dummy(&address, 0..1, &[MASTERNODE_COLLATERAL_DUFFS, 5 * DASH]);
    let collateral = OutPoint::new(funding.txid(), 0);
    {
        let mut wm = wallet.wallet_manager().write().await;
        wm.check_transaction_in_all_wallets(&funding, block(1), true, true)
            .await;
        wm.check_transaction_in_all_wallets(
            &masternode_registration(collateral),
            block(2),
            true,
            true,
        )
        .await;
    }
    assert_eq!(wallet.locked_outpoints().await.unwrap(), vec![collateral]);

    assert!(wallet.unlock_outpoint(collateral).await.unwrap());
    assert!(wallet.locked_outpoints().await.unwrap().is_empty());
    assert_eq!(
        persister.stored.lock().unwrap().last(),
        Some(&BTreeMap::from([(collateral, false)]))
    );
    assert_eq!(wallet.balance().locked(), 0);

    let finalized = wallet
        .core()
        .finalize_transaction(
            core_transaction_builder()
                .set_selection_strategy(SelectionStrategy::LargestFirst)
                .add_output(&dashcore::Address::dummy(Network::Testnet, 92), DASH),
            &crate::SEND_FUNDING_SOURCES,
            0,
            &signer,
        )
        .await
        .unwrap();
    let inputs: Vec<OutPoint> = finalized
        .transaction()
        .input
        .iter()
        .map(|input| input.previous_output)
        .collect();
    assert_eq!(inputs, vec![collateral]);
    wallet.core().abandon_transaction(&finalized).await;

    assert!(wallet.lock_outpoint(collateral).await.unwrap());
    assert!(!wallet.lock_outpoint(collateral).await.unwrap());
    assert_eq!(
        persister.stored.lock().unwrap().last(),
        Some(&BTreeMap::from([(collateral, true)]))
    );
    assert_eq!(wallet.balance().locked(), MASTERNODE_COLLATERAL_DUFFS);
    let err = wallet
        .core()
        .finalize_transaction(
            core_transaction_builder()
                .set_selection_strategy(SelectionStrategy::LargestFirst)
                .add_output(&dashcore::Address::dummy(Network::Testnet, 93), 6 * DASH),
            &crate::SEND_FUNDING_SOURCES,
            0,
            &signer,
        )
        .await
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::CorePooledInsufficientFunds { .. });
}

async fn wallet_with_restored_registration(
    context: TransactionContext,
) -> (
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    WalletId,
    OutPoint,
) {
    let (manager, wallet_id, _generation, _signer) = funded_wallet_manager_with_outputs(
        StandardAccountType::BIP44Account,
        &[MASTERNODE_COLLATERAL_DUFFS, 5 * DASH],
    )
    .await;
    let collateral = coin_worth(
        &manager,
        &wallet_id,
        StandardAccountType::BIP44Account,
        MASTERNODE_COLLATERAL_DUFFS,
    )
    .await;
    let registration = masternode_registration(collateral);
    {
        let mut wm = manager.write().await;
        let info = wm.info_mut(&wallet_id);
        let account = info
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap();
        let record = TransactionRecord::new(
            registration.clone(),
            account.managed_account_type().to_account_type(),
            context,
            TransactionType::ProviderRegistration,
            TransactionDirection::Internal,
            Vec::new(),
            Vec::new(),
            0,
        );
        account
            .transactions_mut()
            .insert(registration.txid(), record);
        assert!(!info.core_wallet.is_outpoint_locked(&collateral));
    }
    (manager, wallet_id, collateral)
}

#[tokio::test]
async fn should_lock_the_collateral_of_a_registration_restored_into_the_history() {
    let (manager, wallet_id, collateral) = wallet_with_restored_registration(block(2)).await;

    let mut wm = manager.write().await;
    let info = wm.info_mut(&wallet_id);
    assert_eq!(
        info.lock_known_masternode_collaterals(&BTreeSet::new()),
        vec![collateral]
    );
    assert!(info
        .lock_known_masternode_collaterals(&BTreeSet::new())
        .is_empty());
    assert!(info.core_wallet.is_outpoint_locked(&collateral));
    assert_eq!(
        info.core_wallet.balance.locked(),
        MASTERNODE_COLLATERAL_DUFFS
    );
    assert_eq!(info.core_wallet.balance.spendable(), 5 * DASH);
}

#[tokio::test]
async fn should_lock_a_named_collateral_of_a_restored_registration_only_once_it_is_mined() {
    let (manager, wallet_id, collateral) =
        wallet_with_restored_registration(TransactionContext::Mempool).await;

    {
        let mut wm = manager.write().await;
        let info = wm.info_mut(&wallet_id);
        assert!(info
            .lock_known_masternode_collaterals(&BTreeSet::new())
            .is_empty());
        assert!(!info.core_wallet.is_outpoint_locked(&collateral));
        assert_eq!(
            info.core_wallet.balance.spendable(),
            MASTERNODE_COLLATERAL_DUFFS + 5 * DASH
        );
    }

    let mut wm = manager.write().await;
    let checked = wm
        .check_transaction_in_all_wallets(
            &masternode_registration(collateral),
            block(3),
            true,
            true,
        )
        .await;
    assert_eq!(
        checked.per_wallet_locked_outpoints,
        BTreeMap::from([(wallet_id, vec![collateral])])
    );
    let info = wm.info(&wallet_id);
    assert!(info.core_wallet.is_outpoint_locked(&collateral));
    assert_eq!(
        info.core_wallet.balance.locked(),
        MASTERNODE_COLLATERAL_DUFFS
    );
}

async fn wallet_awaiting_a_collateral() -> (
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    WalletId,
    Transaction,
    OutPoint,
) {
    let (manager, wallet_id, _generation, _signer) =
        funded_wallet_manager_with_outputs(StandardAccountType::BIP44Account, &[5 * DASH]).await;
    let address = {
        let wm = manager.read().await;
        let info = wm.info(&wallet_id);
        info.core_wallet
            .first_bip44_managed_account()
            .unwrap()
            .utxos
            .values()
            .next()
            .unwrap()
            .address
            .clone()
    };
    let incoming = Transaction {
        output: vec![TxOut {
            value: MASTERNODE_COLLATERAL_DUFFS,
            script_pubkey: address.script_pubkey(),
        }],
        ..Transaction::dummy(&address, 7..8, &[1])
    };
    let collateral = OutPoint::new(incoming.txid(), 0);
    (manager, wallet_id, incoming, collateral)
}

#[tokio::test]
async fn should_lock_a_tracked_collateral_only_once_the_wallet_holds_its_coin() {
    let (manager, wallet_id, incoming, collateral) = wallet_awaiting_a_collateral().await;

    assert!(track_masternode_collaterals(
        &mut *manager.write().await,
        &BTreeSet::from([collateral])
    )
    .is_empty());
    let mut wm = manager.write().await;
    assert!(wm
        .info(&wallet_id)
        .core_wallet
        .locked_outpoints()
        .is_empty());

    let checked = wm
        .check_transaction_in_all_wallets(&incoming, block(3), true, true)
        .await;
    assert_eq!(
        checked.per_wallet_locked_outpoints,
        BTreeMap::from([(wallet_id, vec![collateral])])
    );
    let info = wm.info(&wallet_id);
    assert_eq!(
        info.core_wallet.balance.locked(),
        MASTERNODE_COLLATERAL_DUFFS
    );
    assert_eq!(info.core_wallet.balance.spendable(), 5 * DASH);
}

#[tokio::test]
async fn should_leave_an_arriving_coin_spendable_when_no_tracked_masternode_names_it() {
    let (manager, wallet_id, incoming, collateral) = wallet_awaiting_a_collateral().await;
    let other = OutPoint::new(collateral.txid, 1);
    track_masternode_collaterals(&mut *manager.write().await, &BTreeSet::from([other]));

    let mut wm = manager.write().await;
    let checked = wm
        .check_transaction_in_all_wallets(&incoming, block(3), true, true)
        .await;
    assert!(checked.per_wallet_locked_outpoints.is_empty());
    let info = wm.info(&wallet_id);
    assert_eq!(info.core_wallet.balance.locked(), 0);
    assert_eq!(
        info.core_wallet.balance.spendable(),
        MASTERNODE_COLLATERAL_DUFFS + 5 * DASH
    );
}

#[tokio::test]
async fn should_not_reach_the_locks_of_a_wallet_created_again_under_the_same_id() {
    let persister = Arc::new(LockRecordingPersister::default());
    let sdk = fixtures::mock_sdk();
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&persister),
        Arc::new(NoopTestEventHandler) as _,
    ));
    let seed = [0x3D; 64];
    let removed = manager.seeded_wallet(Network::Testnet, &seed).await;
    manager.remove_wallet(&removed.wallet_id()).await.unwrap();
    let current = manager.seeded_wallet(Network::Testnet, &seed).await;
    let outpoint = OutPoint::new(Txid::from_byte_array([0x51; 32]), 0);
    assert!(current.lock_outpoint(outpoint).await.unwrap());

    assert_matches!(
        removed.unlock_outpoint(outpoint).await,
        Err(PlatformWalletError::WalletNotFound(_))
    );
    assert_matches!(
        removed.locked_outpoints().await,
        Err(PlatformWalletError::WalletNotFound(_))
    );
    assert_eq!(current.locked_outpoints().await.unwrap(), vec![outpoint]);
    assert_eq!(
        persister.stored.lock().unwrap().last(),
        Some(&BTreeMap::from([(outpoint, true)]))
    );
}

/// What is stored for `outpoint` when a lock made earlier reaches the store only now.
async fn store_late(
    manager: &PlatformWalletManager<RecordingPersister>,
    persister: &RecordingPersister,
    wallet_id: WalletId,
    outpoint: OutPoint,
) -> usize {
    persister.clear_stored();
    let wallets = manager.wallet_manager.read().await;
    persist_outpoint_locks(
        &manager.commits,
        &wallets,
        BTreeMap::from([(wallet_id, vec![outpoint])]),
    );
    stores_of(persister, &outpoint)
}

#[tokio::test]
async fn should_store_a_late_lock_only_while_the_wallet_still_holds_it() {
    let persister = Arc::new(RecordingPersister::new());
    let (manager, wallet) = wallet_on(Arc::clone(&persister)).await;
    let outpoint = some_outpoint();
    let wallet_id = wallet.wallet_id();
    wallet.lock_outpoint(outpoint).await.unwrap();
    assert_eq!(
        store_late(&manager, &persister, wallet_id, outpoint).await,
        1
    );

    wallet.unlock_outpoint(outpoint).await.unwrap();

    assert_eq!(
        store_late(&manager, &persister, wallet_id, outpoint).await,
        0
    );
}

#[tokio::test]
async fn should_not_store_the_late_lock_of_a_removed_wallet_for_its_successor() {
    let persister = Arc::new(RecordingPersister::new());
    let (manager, wallet) = wallet_on(Arc::clone(&persister)).await;
    let outpoint = some_outpoint();
    let wallet_id = wallet.wallet_id();
    wallet.lock_outpoint(outpoint).await.unwrap();
    manager.remove_wallet(&wallet_id).await.unwrap();
    let successor = manager.seeded_wallet(Network::Testnet, &[0x4D; 64]).await;
    assert_eq!(successor.wallet_id(), wallet_id);

    assert_eq!(
        store_late(&manager, &persister, wallet_id, outpoint).await,
        0
    );
}

#[tokio::test]
async fn should_leave_a_coin_spendable_that_arrives_after_its_masternode_is_untracked() {
    let (manager, wallet_id, incoming, collateral) = wallet_awaiting_a_collateral().await;
    track_masternode_collaterals(&mut *manager.write().await, &BTreeSet::from([collateral]));

    let untracking = Arc::clone(&manager);
    tokio::task::spawn_blocking(move || {
        untrack_masternode_collateral_blocking(&untracking, &collateral)
    })
    .await
    .unwrap();

    let mut wm = manager.write().await;
    let checked = wm
        .check_transaction_in_all_wallets(&incoming, block(3), true, true)
        .await;
    assert!(checked.per_wallet_locked_outpoints.is_empty());
    let info = wm.info(&wallet_id);
    assert_eq!(info.core_wallet.balance.locked(), 0);
}

#[tokio::test]
async fn should_lock_a_held_collateral_when_it_becomes_tracked_and_not_again_on_a_refresh() {
    let (manager, wallet_id, _generation, _signer) = funded_wallet_manager_with_outputs(
        StandardAccountType::BIP44Account,
        &[MASTERNODE_COLLATERAL_DUFFS, 5 * DASH],
    )
    .await;
    let collateral = coin_worth(
        &manager,
        &wallet_id,
        StandardAccountType::BIP44Account,
        MASTERNODE_COLLATERAL_DUFFS,
    )
    .await;
    let tracked = BTreeSet::from([collateral]);

    assert_eq!(
        track_masternode_collaterals(&mut *manager.write().await, &tracked),
        BTreeMap::from([(wallet_id, vec![collateral])])
    );
    {
        let mut wm = manager.write().await;
        let info = wm.info_mut(&wallet_id);
        assert_eq!(
            info.core_wallet.balance.locked(),
            MASTERNODE_COLLATERAL_DUFFS
        );
        assert!(info.core_wallet.unlock_outpoint(&collateral));
    }

    assert!(track_masternode_collaterals(&mut *manager.write().await, &tracked).is_empty());
    let wm = manager.read().await;
    let info = wm.info(&wallet_id);
    assert!(!info.core_wallet.is_outpoint_locked(&collateral));
}

/// The wallet keeps the coin of an asset lock it may still send. What the user asks for about the
/// same coin is stored, and holds once the asset lock is gone.
#[tokio::test]
async fn should_keep_a_users_coin_lock_apart_from_the_one_for_an_unsent_asset_lock() {
    for (asked, stays_locked) in [
        (vec![], false),
        (vec![true], true),
        (vec![false], false),
        (vec![true, false], false),
    ] {
        let persister = Arc::new(RecordingPersister::new());
        let (_manager, wallet) = wallet_on(Arc::clone(&persister)).await;
        let coin = some_outpoint();
        let asset_lock = OutPoint::new(Txid::from_byte_array([0x6E; 32]), 0);
        let is_locked = async || {
            let wm = wallet.wallet_manager().read().await;
            let info = wm.info(&wallet.wallet_id());
            info.core_wallet.is_outpoint_locked(&coin)
        };
        {
            let mut wm = wallet.wallet_manager().write().await;
            let info = wm.info_mut(&wallet.wallet_id());
            info.core_wallet.lock_outpoint(coin);
            let kept = BTreeMap::from([(coin, false)]);
            info.unsent_locks.insert(asset_lock, kept);
        }
        assert!(wallet.locked_outpoints().await.unwrap().is_empty());

        for (stores, locked) in asked.iter().enumerate() {
            if *locked {
                assert!(wallet.lock_outpoint(coin).await.unwrap());
            } else {
                let was_locked = stores > 0;
                assert_eq!(wallet.unlock_outpoint(coin).await.unwrap(), was_locked);
            }
            assert_eq!(stores_of(&persister, &coin), stores + 1, "{asked:?}");
            let listed = wallet.locked_outpoints().await.unwrap();
            assert_eq!(listed.contains(&coin), *locked, "{asked:?}");
            assert!(
                is_locked().await,
                "{asked:?}: the asset lock still needs it"
            );
        }

        let mut wm = wallet.wallet_manager().write().await;
        wm.info_mut(&wallet.wallet_id()).untrack_lock(&asset_lock);
        drop(wm);
        assert_eq!(is_locked().await, stays_locked, "{asked:?}");
    }
}

/// The registration finds the coin locked already, so it reports no lock of its own.
#[tokio::test]
async fn should_keep_a_collateral_locked_that_was_named_while_the_coin_was_kept() {
    let (_manager, wallet) = wallet_on(Arc::new(RecordingPersister::new())).await;
    let address = wallet
        .core()
        .next_receive_address_for_account(0)
        .await
        .unwrap();
    let funding = Transaction::dummy(&address, 0..1, &[MASTERNODE_COLLATERAL_DUFFS]);
    let collateral = OutPoint::new(funding.txid(), 0);
    let asset_lock = OutPoint::new(Txid::from_byte_array([0x6E; 32]), 0);
    let mut wm = wallet.wallet_manager().write().await;
    wm.check_transaction_in_all_wallets(&funding, block(1), true, true)
        .await;
    let info = wm.info_mut(&wallet.wallet_id());
    info.core_wallet.lock_outpoint(collateral);
    let kept = BTreeMap::from([(collateral, false)]);
    info.unsent_locks.insert(asset_lock, kept);

    let registration = masternode_registration(collateral);
    wm.check_transaction_in_all_wallets(&registration, block(2), true, true)
        .await;
    let info = wm.info_mut(&wallet.wallet_id());
    info.untrack_lock(&asset_lock);

    assert!(info.core_wallet.is_outpoint_locked(&collateral));
}
