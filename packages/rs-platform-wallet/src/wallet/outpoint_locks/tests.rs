use std::sync::{Arc, Mutex};

use crate::wallet::core::core_transaction_builder;
use dashcore::{BlockHash, Network, TxOut};
use key_wallet::account::account_type::StandardAccountType;
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::{TransactionDirection, TransactionRecord};
use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::managed_wallet_info::coin_selection::SelectionStrategy;
use key_wallet::wallet::Wallet;

use super::*;
use crate::changeset::{
    ClientStartState, PersistenceCapabilities, PersistenceError, PersistenceErrorKind,
    PlatformWalletPersistence,
};
use crate::test_support::{
    coin_worth, funded_wallet_manager_with_outputs, masternode_registration,
    DurabilityTestPersister, FlushAnswer, NoopTestEventHandler, WalletSigner,
    MASTERNODE_COLLATERAL_DUFFS,
};
use crate::wallet::platform_wallet::WalletId;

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
                self.stored
                    .lock()
                    .expect("stored locks")
                    .push(core.outpoint_locks);
            }
        }
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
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

/// A wallet on `persister`, with the manager that keeps it alive.
async fn wallet_on(
    persister: Arc<DurabilityTestPersister>,
) -> (
    Arc<crate::PlatformWalletManager<DurabilityTestPersister>>,
    Arc<PlatformWallet>,
) {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let manager = Arc::new(crate::PlatformWalletManager::new(
        sdk,
        persister,
        Arc::new(NoopTestEventHandler) as _,
    ));
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &[0x4D; 64],
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("create wallet");
    (manager, wallet)
}

fn some_outpoint() -> OutPoint {
    OutPoint::new(Txid::from_byte_array([0x5E; 32]), 0)
}

/// How many of the stored changesets carry a lock of `outpoint`.
fn stores_of(persister: &DurabilityTestPersister, outpoint: &OutPoint) -> usize {
    persister
        .stored
        .lock()
        .expect("stored")
        .iter()
        .filter(|changeset| {
            changeset
                .core
                .as_ref()
                .is_some_and(|core| core.outpoint_locks.contains_key(outpoint))
        })
        .count()
}

/// A flush that succeeds over a buffer another drain emptied does not
/// vouch for the lock: it is reported as a flush that failed for good.
#[tokio::test]
async fn should_report_a_lock_another_flush_dropped() {
    let persister = Arc::new(DurabilityTestPersister::buffered(
        PersistenceCapabilities::NONE,
    ));
    let (_manager, wallet) = wallet_on(Arc::clone(&persister)).await;
    persister.answer_flushes_with(FlushAnswer::FindsTheBufferDropped);

    let dropped = wallet.lock_outpoint(some_outpoint()).await;

    assert!(matches!(
        dropped,
        Err(PlatformWalletError::PersisterFlush(error))
            if error.kind() == Some(PersistenceErrorKind::Fatal)
    ));
}

#[tokio::test]
async fn should_report_a_failed_flush_with_the_backends_kind() {
    let persister = Arc::new(DurabilityTestPersister::buffered(
        PersistenceCapabilities::NONE,
    ));
    let (_manager, wallet) = wallet_on(Arc::clone(&persister)).await;
    persister.answer_flushes_with(FlushAnswer::Fails(PersistenceErrorKind::Transient));

    let failed = wallet.lock_outpoint(some_outpoint()).await;

    assert!(matches!(
        failed,
        Err(PlatformWalletError::PersisterFlush(error)) if error.is_transient()
    ));
}

#[tokio::test]
async fn should_not_flush_a_lock_stored_inline() {
    let persister = Arc::new(DurabilityTestPersister::inline(
        PersistenceCapabilities::NONE,
    ));
    let (_manager, wallet) = wallet_on(Arc::clone(&persister)).await;
    let outpoint = some_outpoint();
    let flushes_before = persister.flush_count();
    persister.answer_flushes_with(FlushAnswer::Fails(PersistenceErrorKind::Fatal));

    assert!(wallet.lock_outpoint(outpoint).await.expect("lock"));

    assert_eq!(persister.flush_count(), flushes_before);
    assert_eq!(stores_of(&persister, &outpoint), 1);
}

/// The lock is stored even when nothing changed, so the call made again
/// after a failure repeats the store.
#[tokio::test]
async fn should_store_the_lock_again_after_a_failed_flush() {
    let persister = Arc::new(DurabilityTestPersister::buffered(
        PersistenceCapabilities::NONE,
    ));
    let (_manager, wallet) = wallet_on(Arc::clone(&persister)).await;
    let outpoint = some_outpoint();
    persister.answer_flushes_with(FlushAnswer::Fails(PersistenceErrorKind::Fatal));
    assert!(wallet.lock_outpoint(outpoint).await.is_err());

    persister.answer_flushes_with(FlushAnswer::Commits);
    let again = wallet.lock_outpoint(outpoint).await.expect("lock again");

    assert!(!again, "the outpoint was locked in memory already");
    assert_eq!(stores_of(&persister, &outpoint), 2);
}

/// Unlocking through the wallet persists the unlock and hands the
/// collateral back to coin selection; locking again persists the lock
/// and takes it back out.
#[tokio::test]
async fn should_persist_explicit_unlock_and_lock_and_spend_the_collateral_only_while_unlocked() {
    let persister = Arc::new(LockRecordingPersister::default());
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let manager = Arc::new(crate::PlatformWalletManager::new(
        sdk,
        Arc::clone(&persister),
        Arc::new(NoopTestEventHandler) as _,
    ));
    let seed = [0x3C; 64];
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("create wallet");
    let signer = WalletSigner::for_wallet(
        Wallet::from_seed_bytes(
            seed,
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("seed wallet"),
    );

    let address = wallet
        .core()
        .next_receive_address_for_account(0)
        .await
        .expect("receive address");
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
    assert_eq!(
        wallet.locked_outpoints().await.expect("locks"),
        vec![collateral]
    );

    assert!(wallet.unlock_outpoint(collateral).await.expect("unlock"));
    assert!(wallet.locked_outpoints().await.expect("locks").is_empty());
    assert_eq!(
        persister.stored.lock().expect("stored locks").last(),
        Some(&BTreeMap::from([(collateral, false)])),
        "the unlock is persisted"
    );
    assert_eq!(
        wallet.balance().locked(),
        0,
        "the UI balance follows the unlock"
    );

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
        .expect("the unlocked collateral funds the send");
    let inputs: Vec<OutPoint> = finalized
        .transaction()
        .input
        .iter()
        .map(|input| input.previous_output)
        .collect();
    assert_eq!(
        inputs,
        vec![collateral],
        "largest-first takes the unlocked collateral"
    );
    wallet.core().abandon_transaction(&finalized).await;

    assert!(wallet.lock_outpoint(collateral).await.expect("lock"));
    assert!(
        !wallet.lock_outpoint(collateral).await.expect("lock again"),
        "a second lock changes nothing"
    );
    assert_eq!(
        persister.stored.lock().expect("stored locks").last(),
        Some(&BTreeMap::from([(collateral, true)])),
        "the lock is persisted"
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
        .expect_err("locked again, the collateral cannot fund 6 DASH");
    assert!(
        matches!(err, PlatformWalletError::CorePooledInsufficientFunds { .. }),
        "expected a funding shortfall, got {err:?}"
    );
}

/// A wallet holding a 1,000 DASH collateral and 5 DASH, with a ProRegTx
/// naming the collateral restored into its history in `context` without a
/// transaction check (the mobile restore stages provider transactions
/// directly). Returns the manager, the wallet and the collateral.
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
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet");
        let account = info
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("bip44 account");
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

/// A registration restored into the history without a transaction check
/// has its collateral locked by the known-masternode pass, once.
#[tokio::test]
async fn should_lock_the_collateral_of_a_registration_restored_into_the_history() {
    let (manager, wallet_id, collateral) = wallet_with_restored_registration(block(2)).await;

    let mut wm = manager.write().await;
    let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet");
    assert_eq!(
        info.lock_known_masternode_collaterals(&BTreeSet::new()),
        vec![collateral],
        "the new lock is handed back for persistence"
    );
    assert!(
        info.lock_known_masternode_collaterals(&BTreeSet::new())
            .is_empty(),
        "a lock is added once"
    );
    assert!(info.core_wallet.is_outpoint_locked(&collateral));
    assert_eq!(
        info.core_wallet.balance.locked(),
        MASTERNODE_COLLATERAL_DUFFS
    );
    assert_eq!(info.core_wallet.balance.spendable(), 5 * DASH);
}

/// An unconfirmed ProRegTx in the history is not a registration yet: the
/// known-masternode pass leaves the collateral it names spendable, as a
/// transaction check does, and the block holding it locks the collateral.
#[tokio::test]
async fn should_lock_a_named_collateral_of_a_restored_registration_only_once_it_is_mined() {
    let (manager, wallet_id, collateral) =
        wallet_with_restored_registration(TransactionContext::Mempool).await;

    {
        let mut wm = manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet");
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
        BTreeMap::from([(wallet_id, vec![collateral])]),
        "the check reports the lock, which its event carries to the persister"
    );
    let info = wm.get_wallet_info(&wallet_id).expect("wallet");
    assert!(info.core_wallet.is_outpoint_locked(&collateral));
    assert_eq!(
        info.core_wallet.balance.locked(),
        MASTERNODE_COLLATERAL_DUFFS
    );
}

/// A wallet holding one 5 DASH coin, and a transaction paying it a 1,000
/// DASH coin it has not seen yet. Returns the manager, the wallet, that
/// transaction and the coin it creates.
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
        let info = wm.get_wallet_info(&wallet_id).expect("wallet");
        info.core_wallet
            .first_bip44_managed_account()
            .expect("bip44 account")
            .utxos
            .values()
            .next()
            .expect("funded coin")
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

/// A tracked masternode's collateral the wallet does not hold is not
/// locked there and is not listed. It is locked by the transaction check
/// that brings the coin in, which reports the lock for its wallet event.
#[tokio::test]
async fn should_lock_a_tracked_collateral_only_once_the_wallet_holds_its_coin() {
    let (manager, wallet_id, incoming, collateral) = wallet_awaiting_a_collateral().await;

    assert!(
        track_masternode_collaterals(&manager, &BTreeSet::from([collateral]))
            .await
            .is_empty(),
        "nothing is locked in a wallet that does not hold the coin"
    );
    let mut wm = manager.write().await;
    assert!(wm
        .get_wallet_info(&wallet_id)
        .expect("wallet")
        .core_wallet
        .locked_outpoints()
        .is_empty());

    let checked = wm
        .check_transaction_in_all_wallets(&incoming, block(3), true, true)
        .await;
    assert_eq!(
        checked.per_wallet_locked_outpoints,
        BTreeMap::from([(wallet_id, vec![collateral])]),
        "the check that brings the coin in reports its lock"
    );
    let info = wm.get_wallet_info(&wallet_id).expect("wallet");
    assert_eq!(
        info.core_wallet.balance.locked(),
        MASTERNODE_COLLATERAL_DUFFS
    );
    assert_eq!(info.core_wallet.balance.spendable(), 5 * DASH);
}

/// A coin that is no tracked masternode's collateral arrives spendable.
#[tokio::test]
async fn should_leave_an_arriving_coin_spendable_when_no_tracked_masternode_names_it() {
    let (manager, wallet_id, incoming, collateral) = wallet_awaiting_a_collateral().await;
    let other = OutPoint::new(collateral.txid, 1);
    track_masternode_collaterals(&manager, &BTreeSet::from([other])).await;

    let mut wm = manager.write().await;
    let checked = wm
        .check_transaction_in_all_wallets(&incoming, block(3), true, true)
        .await;
    assert!(checked.per_wallet_locked_outpoints.is_empty());
    let info = wm.get_wallet_info(&wallet_id).expect("wallet");
    assert_eq!(info.core_wallet.balance.locked(), 0);
    assert_eq!(
        info.core_wallet.balance.spendable(),
        MASTERNODE_COLLATERAL_DUFFS + 5 * DASH
    );
}

/// A handle to a removed wallet does not reach the wallet created again
/// from the same seed: it neither lists nor changes that wallet's locks.
#[tokio::test]
async fn should_not_reach_the_locks_of_a_wallet_created_again_under_the_same_id() {
    let persister = Arc::new(LockRecordingPersister::default());
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let manager = Arc::new(crate::PlatformWalletManager::new(
        sdk,
        Arc::clone(&persister),
        Arc::new(NoopTestEventHandler) as _,
    ));
    let seed = [0x3D; 64];
    let removed = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("create wallet");
    manager
        .remove_wallet(&removed.wallet_id())
        .await
        .expect("remove wallet");
    let current = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("create the wallet again");
    let outpoint = OutPoint::new(Txid::from_byte_array([0x51; 32]), 0);
    assert!(current.lock_outpoint(outpoint).await.expect("lock"));

    assert!(matches!(
        removed.unlock_outpoint(outpoint).await,
        Err(PlatformWalletError::WalletNotFound(_))
    ));
    assert!(matches!(
        removed.locked_outpoints().await,
        Err(PlatformWalletError::WalletNotFound(_))
    ));
    assert_eq!(
        current.locked_outpoints().await.expect("locks"),
        vec![outpoint]
    );
    assert_eq!(
        persister.stored.lock().expect("stored locks").last(),
        Some(&BTreeMap::from([(outpoint, true)])),
        "the removed handle stored no unlock"
    );
}

/// Once a masternode is no longer tracked its collateral is not watched:
/// a coin that arrives at it afterwards is an ordinary coin.
#[tokio::test]
async fn should_leave_a_coin_spendable_that_arrives_after_its_masternode_is_untracked() {
    let (manager, wallet_id, incoming, collateral) = wallet_awaiting_a_collateral().await;
    track_masternode_collaterals(&manager, &BTreeSet::from([collateral])).await;

    let untracking = Arc::clone(&manager);
    tokio::task::spawn_blocking(move || {
        untrack_masternode_collateral_blocking(&untracking, &collateral)
    })
    .await
    .expect("untrack");

    let mut wm = manager.write().await;
    let checked = wm
        .check_transaction_in_all_wallets(&incoming, block(3), true, true)
        .await;
    assert!(checked.per_wallet_locked_outpoints.is_empty());
    let info = wm.get_wallet_info(&wallet_id).expect("wallet");
    assert_eq!(info.core_wallet.balance.locked(), 0);
}

/// Tracking a masternode whose collateral the wallet already holds locks
/// it at once, in that wallet. A later refresh of the same masternode
/// leaves an unlock by hand alone.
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
        track_masternode_collaterals(&manager, &tracked).await,
        BTreeMap::from([(wallet_id, vec![collateral])]),
        "the new lock is handed back for persistence"
    );
    {
        let mut wm = manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet");
        assert_eq!(
            info.core_wallet.balance.locked(),
            MASTERNODE_COLLATERAL_DUFFS
        );
        assert!(info.core_wallet.unlock_outpoint(&collateral));
    }

    assert!(
        track_masternode_collaterals(&manager, &tracked)
            .await
            .is_empty(),
        "a refresh does not lock again what was unlocked by hand"
    );
    let wm = manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).expect("wallet");
    assert!(!info.core_wallet.is_outpoint_locked(&collateral));
}
