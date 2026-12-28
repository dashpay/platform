//! An asset lock that Core has not settled keeps its inputs across a load, whatever its row's
//! status is and whatever the host put back with it.

use crate::test_support::prelude::*;

use std::time::Instant;

use dashcore::blockdata::transaction::special_transaction::asset_lock::AssetLockPayload;
use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
use dashcore::ephemerealdata::instant_lock::InstantLock;
use dashcore::{Address, Block, BlockHash, OutPoint, ScriptBuf, Transaction, TxIn, TxOut, Txid};
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
use dpp::prelude::AssetLockProof;
use key_wallet::managed_account::transaction_record::{TransactionDirection, TransactionRecord};
use key_wallet::test_utils::TestWalletContext;
use key_wallet::transaction_checking::TransactionType;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::Utxo;

use crate::changeset::{ClientWalletStartState, CoreChangeSet, IdentityManagerStartState};
use crate::test_support::block_rescan::{process_block_once, see_in_mempool, transaction_spending};
use crate::test_support::{NoopTestEventHandler, RecordingPersister};
use crate::wallet::asset_lock::restored_record::held_output_details;
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};

const COIN: u64 = 1_000_000;
const CREDIT: u64 = 600_000;
const FEE: u64 = 1_000;
const CHANGE: u64 = COIN - CREDIT - FEE;

fn in_block(height: u32) -> TransactionContext {
    TransactionContext::InBlock(BlockInfo::new(height, BlockHash::all_zeros(), 1))
}

/// What a host hands back at load, before the wallet applies anything itself.
struct Host {
    ctx: TestWalletContext,
    locks: Vec<TrackedAssetLock>,
    sends: Vec<Transaction>,
}

impl Host {
    /// A wallet with `coins` mined coins of [`COIN`] each, and their outpoints.
    async fn holding(coins: usize) -> (Self, Vec<OutPoint>) {
        let mut ctx = TestWalletContext::new_random();
        let funding = Transaction::dummy(&ctx.receive_address, 0..1, &vec![COIN; coins]);
        assert!(
            ctx.check_transaction(&funding, in_block(100))
                .await
                .is_relevant
        );
        let outpoints = (0..coins as u32)
            .map(|vout| OutPoint::new(funding.txid(), vout))
            .collect();
        let host = Self {
            ctx,
            locks: Vec::new(),
            sends: Vec::new(),
        };
        (host, outpoints)
    }

    fn change_address(&mut self) -> Address {
        let xpub = self.ctx.xpub;
        self.ctx
            .managed_wallet
            .first_bip44_managed_account_mut()
            .unwrap()
            .next_change_address(Some(&xpub))
            .unwrap()
    }

    fn credit_pool_top(&self) -> Option<u32> {
        credit_pool_top(&self.ctx.managed_wallet.accounts)
    }

    /// The last address the registration funding account has derived: using it moves the window.
    fn last_credit_address(&self) -> Address {
        let account = self
            .ctx
            .managed_wallet
            .accounts
            .identity_registration
            .as_ref()
            .unwrap();
        let pool = account.managed_account_type().address_pools()[0];
        pool.address_at_index(pool.highest_generated().unwrap())
            .unwrap()
    }

    /// An asset lock spending `inputs`, with [`CREDIT`] locked and the rest less the fee as
    /// change. `nonce` only makes the txid another one.
    fn lock_spending(&mut self, inputs: &[OutPoint], total: u64, nonce: u32) -> Transaction {
        Transaction {
            version: 3,
            lock_time: nonce,
            input: inputs
                .iter()
                .map(|previous_output| TxIn {
                    previous_output: *previous_output,
                    ..Default::default()
                })
                .collect(),
            output: vec![
                TxOut {
                    value: CREDIT,
                    script_pubkey: ScriptBuf::new_op_return(&[]),
                },
                TxOut {
                    value: total - CREDIT - FEE,
                    script_pubkey: self.change_address().script_pubkey(),
                },
            ],
            special_transaction_payload: Some(TransactionPayload::AssetLockPayloadType(
                AssetLockPayload::new(vec![TxOut {
                    value: CREDIT,
                    script_pubkey: self.last_credit_address().script_pubkey(),
                }]),
            )),
        }
    }

    fn account(&mut self) -> &mut key_wallet::managed_account::ManagedCoreFundsAccount {
        self.ctx
            .managed_wallet
            .first_bip44_managed_account_mut()
            .unwrap()
    }

    /// The change coin of `lock` as a host has it once it saw the transaction: InstantSend-locked
    /// here, so a test sees whether a load keeps the flag.
    fn store_change(&mut self, lock: &Transaction) {
        let network = self.account().network();
        let outpoint = change_of(lock);
        let output = lock.output[1].clone();
        let address = Address::from_script(&output.script_pubkey, network).unwrap();
        let mut coin = Utxo::new(outpoint, output, address, 0, false);
        coin.is_instantlocked = true;
        self.account().utxos.insert(outpoint, coin);
        self.ctx.managed_wallet.update_balance();
    }

    /// The record `restore_unresolved_asset_lock_tx_records` puts back: the transaction without
    /// its spend.
    fn store_bare_record(&mut self, lock: &Transaction, context: TransactionContext) {
        let account = self.account();
        let record = TransactionRecord::new(
            lock.clone(),
            account.managed_account_type().to_account_type(),
            context,
            TransactionType::AssetLock,
            TransactionDirection::Internal,
            Vec::new(),
            held_output_details(account, lock),
            0,
        );
        account.transactions_mut().insert(record.txid, record);
    }

    async fn load(&self) -> Loaded {
        self.load_on(fixtures::mock_sdk()).await
    }

    async fn load_on(&self, sdk: Arc<dash_sdk::Sdk>) -> Loaded {
        let wallet = self.ctx.wallet.clone();
        let wallet_info = self.ctx.managed_wallet.clone();
        let sends = self.sends.clone();
        let locks: BTreeMap<OutPoint, TrackedAssetLock> = self
            .locks
            .iter()
            .map(|lock| (lock.out_point, lock.clone()))
            .collect();
        let wallet_id = wallet.compute_wallet_id();
        let persister = RecordingPersister::new().loading(move || ClientStartState {
            wallets: BTreeMap::from([(
                wallet_id,
                ClientWalletStartState {
                    wallet: wallet.clone(),
                    wallet_info: wallet_info.clone(),
                    identity_manager: IdentityManagerStartState::default(),
                    unused_asset_locks: BTreeMap::from([(0, locks.clone())]),
                    unconfirmed_outgoing_txs: sends.clone(),
                    dashpay_backfill: Default::default(),
                    funding_issuance_floors: Default::default(),
                },
            )]),
            ..Default::default()
        });
        let manager =
            PlatformWalletManager::new(sdk, Arc::new(persister), Arc::new(NoopTestEventHandler));
        manager.load_from_persistor().await.unwrap();
        Loaded { manager, wallet_id }
    }
}

struct Loaded {
    manager: PlatformWalletManager<RecordingPersister>,
    wallet_id: WalletId,
}

impl Loaded {
    async fn coins(&self) -> BTreeMap<OutPoint, Utxo> {
        let wm = self.manager.wallet_manager.read().await;
        let account = wm
            .info(&self.wallet_id)
            .core_wallet
            .first_bip44_managed_account()
            .unwrap();
        account.utxos.clone()
    }

    async fn outpoints(&self) -> Vec<OutPoint> {
        self.coins().await.into_keys().collect()
    }

    async fn record(&self, txid: &Txid) -> Option<TransactionRecord> {
        let wm = self.manager.wallet_manager.read().await;
        let account = wm
            .info(&self.wallet_id)
            .core_wallet
            .first_bip44_managed_account()
            .unwrap();
        account.transactions().get(txid).cloned()
    }

    /// The balance the load published.
    async fn total(&self) -> u64 {
        let wallet = self.manager.registered_wallet(&self.wallet_id).await;
        wallet.balance().total()
    }

    /// The first changeset the event adapter stores with a transaction in it.
    async fn first_stored_transaction(&self) -> CoreChangeSet {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let stored = self.manager.persister.stored_changesets();
            let mut core = stored.into_iter().filter_map(|changes| changes.core);
            if let Some(core) = core.find(|core| !core.account_records.is_empty()) {
                return core;
            }
            assert!(Instant::now() < deadline, "no transaction is stored");
            tokio::task::yield_now().await;
        }
    }

    async fn mine(&self, transaction: &Transaction, height: u32) {
        let block = Block::dummy(height, vec![transaction.clone()]);
        process_block_once(&self.manager.wallet_manager, self.wallet_id, &block, height).await;
    }
}

fn credit_pool_top(accounts: &key_wallet::account::ManagedAccountCollection) -> Option<u32> {
    let account = accounts.identity_registration.as_ref().unwrap();
    account.managed_account_type().address_pools()[0].highest_generated()
}

fn outpoints_of(coins: &[Utxo]) -> Vec<OutPoint> {
    coins.iter().map(|coin| coin.outpoint).collect()
}

fn change_of(lock: &Transaction) -> OutPoint {
    OutPoint::new(lock.txid(), 1)
}

fn row(transaction: &Transaction, status: AssetLockStatus) -> TrackedAssetLock {
    TrackedAssetLock {
        operation_id: None,
        out_point: OutPoint::new(transaction.txid(), 0),
        transaction: transaction.clone(),
        account_index: 0,
        funding_type: AssetLockFundingType::IdentityRegistration,
        identity_index: 0,
        amount: CREDIT,
        status,
        proof: None,
        shielded_recipient: None,
        identity_recipient: None,
        minimum_recipient_credits: None,
        platform_address_recipients: None,
    }
}

fn proven_row(transaction: &Transaction, status: AssetLockStatus) -> TrackedAssetLock {
    TrackedAssetLock {
        proof: Some(AssetLockProof::Instant(InstantAssetLockProof::new(
            InstantLock {
                txid: transaction.txid(),
                ..InstantLock::default()
            },
            transaction.clone(),
            0,
        ))),
        ..row(transaction, status)
    }
}

/// The host knows only the row: a lock killed before its transaction was seen, or a host that
/// restores no record for it.
#[tokio::test]
async fn should_keep_the_inputs_of_a_lock_no_block_has_spent_after_a_load() {
    for status in [
        AssetLockStatus::Built,
        AssetLockStatus::Broadcast,
        AssetLockStatus::InstantSendLocked,
        AssetLockStatus::Consumed,
    ] {
        let (mut host, coins) = Host::holding(1).await;
        let lock = host.lock_spending(&coins, COIN, 0);
        host.locks = vec![match status {
            AssetLockStatus::Built | AssetLockStatus::Broadcast => row(&lock, status.clone()),
            _ => proven_row(&lock, status.clone()),
        }];

        let loaded = host.load().await;

        assert_eq!(
            loaded.outpoints().await,
            vec![change_of(&lock)],
            "{status:?}"
        );
        assert_eq!(loaded.total().await, CHANGE, "{status:?}");
    }
}

/// key-wallet ignores a mempool sighting of a transaction it has a record of, so the record the
/// FFI put back has to go first.
#[tokio::test]
async fn should_replace_the_record_the_host_restored_for_a_broadcast_lock() {
    let (mut host, coins) = Host::holding(1).await;
    let lock = host.lock_spending(&coins, COIN, 0);
    host.store_change(&lock);
    host.store_bare_record(&lock, TransactionContext::Mempool);
    host.locks = vec![row(&lock, AssetLockStatus::Broadcast)];

    let loaded = host.load().await;

    let held = loaded.coins().await;
    assert_eq!(
        held.keys().copied().collect::<Vec<_>>(),
        vec![change_of(&lock)]
    );
    assert!(held[&change_of(&lock)].is_instantlocked);
    assert_eq!(loaded.total().await, CHANGE);
    let record = loaded.record(&lock.txid()).await.unwrap();
    assert_eq!(record.input_details.len(), 1);
    assert_eq!(record.input_details[0].value, COIN);
}

#[tokio::test]
async fn should_leave_a_lock_alone_once_a_block_spent_its_inputs() {
    for status in [
        AssetLockStatus::Broadcast,
        AssetLockStatus::ChainLocked,
        AssetLockStatus::RecoveredFromChain,
        AssetLockStatus::Consumed,
    ] {
        for record_restored in [true, false] {
            let (mut host, coins) = Host::holding(2).await;
            let lock = host.lock_spending(&coins[..1], COIN, 0);
            host.ctx.check_transaction(&lock, in_block(101)).await;
            if !record_restored {
                for mut account in host.ctx.managed_wallet.accounts.all_accounts_mut() {
                    account.transactions_mut().remove(&lock.txid());
                }
            }
            host.locks = vec![row(&lock, status.clone())];
            let stored = host.account().utxos.clone();

            let loaded = host.load().await;

            assert_eq!(loaded.coins().await, stored, "{status:?} {record_restored}");
            assert_eq!(loaded.total().await, COIN + CHANGE);
            assert_eq!(
                loaded
                    .record(&lock.txid())
                    .await
                    .map(|record| record.is_confirmed()),
                record_restored.then_some(true),
                "{status:?}"
            );
        }
    }
}

/// The host has the block but has not marked the input spent: the mined record must not become a
/// mempool one.
#[tokio::test]
async fn should_keep_the_mined_record_of_a_lock_whose_input_is_still_listed() {
    let (mut host, coins) = Host::holding(1).await;
    let lock = host.lock_spending(&coins, COIN, 0);
    host.store_bare_record(&lock, in_block(101));
    host.locks = vec![row(&lock, AssetLockStatus::Broadcast)];

    let loaded = host.load().await;

    let record = loaded.record(&lock.txid()).await.unwrap();
    assert_eq!(record.height(), Some(101));
}

/// The lock can no longer confirm, so nothing may hold the input it did not lose.
#[tokio::test]
async fn should_not_replay_a_lock_that_lost_one_of_its_inputs() {
    let (mut host, coins) = Host::holding(2).await;
    let lock = host.lock_spending(&coins, 2 * COIN, 0);
    host.account().utxos.remove(&coins[0]);
    host.ctx.managed_wallet.update_balance();
    host.locks = vec![row(&lock, AssetLockStatus::Broadcast)];

    let loaded = host.load().await;

    assert_eq!(loaded.outpoints().await, vec![coins[1]]);
    assert_eq!(loaded.total().await, COIN);
}

#[tokio::test]
async fn should_let_an_unconfirmed_send_that_took_the_input_first_keep_it() {
    let (mut host, coins) = Host::holding(1).await;
    let lock = host.lock_spending(&coins, COIN, 0);
    let send = transaction_spending(coins[0], &[fixtures::core_address()], COIN - FEE);
    host.locks = vec![row(&lock, AssetLockStatus::Built)];
    host.sends = vec![send.clone()];

    let loaded = host.load().await;

    assert!(loaded.outpoints().await.is_empty());
    assert_eq!(loaded.total().await, 0);
    assert!(loaded.record(&send.txid()).await.is_some());
    assert!(loaded.record(&lock.txid()).await.is_none());
}

#[tokio::test]
async fn should_replay_a_lock_funded_by_the_change_of_another_unfinished_lock() {
    let mut orders = BTreeSet::new();
    for nonce in 0..64 {
        let (mut host, coins) = Host::holding(1).await;
        let first = host.lock_spending(&coins, 2 * COIN, 0);
        let second = host.lock_spending(&[change_of(&first)], 2 * COIN - CREDIT - FEE, nonce);
        let rows = [&first, &second].map(|lock| row(lock, AssetLockStatus::Built));
        if !orders.insert(rows[0].out_point < rows[1].out_point) {
            continue;
        }
        host.locks = rows.to_vec();

        let loaded = host.load().await;

        assert_eq!(loaded.outpoints().await, vec![change_of(&second)]);
        if orders.len() == 2 {
            break;
        }
    }
    assert_eq!(orders.len(), 2, "both key orders ran");
}

/// Two locks on one coin: what a wallet loaded before this replay existed could build.
#[tokio::test]
async fn should_give_a_contested_input_to_the_lock_that_has_a_proof() {
    let mut orders = BTreeSet::new();
    for nonce in 1..64 {
        let (mut host, coins) = Host::holding(1).await;
        let dead = host.lock_spending(&coins, COIN, 0);
        let locked = host.lock_spending(&coins, COIN, nonce);
        let rows = [
            row(&dead, AssetLockStatus::Broadcast),
            proven_row(&locked, AssetLockStatus::InstantSendLocked),
        ];
        if !orders.insert(rows[0].out_point < rows[1].out_point) {
            continue;
        }
        host.locks = rows.to_vec();

        let loaded = host.load().await;

        assert_eq!(loaded.outpoints().await, vec![change_of(&locked)]);
        if orders.len() == 2 {
            break;
        }
    }
    assert_eq!(orders.len(), 2, "both key orders ran");
}

/// Only the proof of an InstantSend lock lets the change be spent before the block.
#[tokio::test]
async fn should_restore_the_finality_of_the_change_from_the_proof() {
    let (mut host, coins) = Host::holding(1).await;
    let lock = host.lock_spending(&coins, COIN, 0);
    for (row, is_final) in [
        (proven_row(&lock, AssetLockStatus::InstantSendLocked), true),
        (row(&lock, AssetLockStatus::Broadcast), false),
    ] {
        host.locks = vec![row];

        let loaded = host.load().await;

        assert_eq!(
            loaded.coins().await[&change_of(&lock)].is_instantlocked,
            is_final
        );
    }
}

/// A payment can spend the change from here on, so the store must not still have the inputs. A host
/// that keeps them until the block has the lock replayed, and stored, at each launch.
#[tokio::test]
async fn should_store_a_replayed_lock_once_its_proof_shows_the_network_took_it() {
    let (mut host, coins) = Host::holding(1).await;
    let lock = host.lock_spending(&coins, COIN, 0);
    let change = change_of(&lock);
    host.locks = vec![proven_row(&lock, AssetLockStatus::InstantSendLocked)];

    for _launch in 0..2 {
        let core = host.load().await.first_stored_transaction().await;

        assert_eq!(outpoints_of(&core.spent_utxos), coins);
        assert_eq!(outpoints_of(&core.new_utxos), [change]);
        let locked: Vec<_> = core.instant_locks_for_non_final_records.keys().collect();
        assert_eq!(locked, [&lock.txid()]);
        // What a host behind the FFI reads the coins from.
        let funding = core
            .account_records
            .iter()
            .find(|record| !record.input_details.is_empty())
            .unwrap();
        assert_eq!(funding.txid, lock.txid());
        assert!(matches!(
            funding.context,
            TransactionContext::InstantSend(_)
        ));
        assert!(core.utxo_credit_verdicts.is_empty(), "the change is held");
    }
}

/// It may never have been sent, and a stored spend would outlive its row.
#[tokio::test]
async fn should_not_store_a_replayed_lock_without_a_proof_before_its_block() {
    let (mut host, coins) = Host::holding(1).await;
    let lock = host.lock_spending(&coins, COIN, 0);
    for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
        host.locks = vec![row(&lock, status)];
        let loaded = host.load().await;

        loaded.mine(&lock, 101).await;

        let first = loaded.first_stored_transaction().await;
        assert!(first.account_records[0].is_confirmed());
    }
}

/// iOS lists a lock past `Broadcast` with its other unconfirmed sends, so it is replayed there.
#[tokio::test]
async fn should_restore_the_finality_of_a_lock_the_host_lists_as_an_unconfirmed_send() {
    let (mut host, coins) = Host::holding(1).await;
    let lock = host.lock_spending(&coins, COIN, 0);
    host.sends = vec![lock.clone()];
    host.locks = vec![proven_row(&lock, AssetLockStatus::InstantSendLocked)];

    let loaded = host.load().await;

    assert!(loaded.coins().await[&change_of(&lock)].is_instantlocked);
}

#[tokio::test]
async fn should_use_the_proof_of_any_row_that_shares_the_transaction() {
    for proven_vout in [0, 1] {
        let (mut host, coins) = Host::holding(1).await;
        let lock = host.lock_spending(&coins, COIN, 0);
        host.locks = [0, 1]
            .map(|vout| TrackedAssetLock {
                out_point: OutPoint::new(lock.txid(), vout),
                ..if vout == proven_vout {
                    proven_row(&lock, AssetLockStatus::InstantSendLocked)
                } else {
                    row(&lock, AssetLockStatus::Broadcast)
                }
            })
            .to_vec();

        let loaded = host.load().await;

        assert!(loaded.coins().await[&change_of(&lock)].is_instantlocked);
    }
}

/// How a lock ends without any Core event about its transaction.
#[derive(Debug, Clone, Copy)]
enum End {
    Used,
    ProvedUsed,
    UsedByOutcome,
    Refunded,
}

/// An ended row can be left out of the next load, so its write is the last that can tell the store
/// what the replayed transaction spent.
#[tokio::test]
async fn should_store_the_coins_of_a_replayed_lock_with_its_end() {
    for end in [
        End::Used,
        End::ProvedUsed,
        End::UsedByOutcome,
        End::Refunded,
    ] {
        let (mut host, coins) = Host::holding(1).await;
        let lock = host.lock_spending(&coins, COIN, 0);
        let row = proven_row(&lock, AssetLockStatus::InstantSendLocked);
        let out_point = row.out_point;
        host.locks = vec![row];
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(out_point, Some(StoredAssetLockInfo::FullyConsumed))
            .await
            .unwrap();
        let loaded = host.load_on(Arc::new(sdk)).await;
        let wallet = loaded.manager.registered_wallet(&loaded.wallet_id).await;
        let locks = wallet.asset_locks();
        loaded.first_stored_transaction().await;
        loaded.manager.persister.clear_stored();

        let ended = match end {
            End::Used => {
                locks.consume_asset_lock(&out_point).await.unwrap();
                None
            }
            End::ProvedUsed => {
                locks.reconcile_with_outpoint(&out_point).await.unwrap();
                None
            }
            End::UsedByOutcome => {
                let mut info = wallet.core().write_info().await.unwrap();
                locks.consume_used_lock(&mut info, &out_point)
            }
            End::Refunded => {
                locks.record_asset_lock_refund(&out_point).await.unwrap();
                None
            }
        };

        let mut stored = loaded.manager.persister.stored_changesets();
        stored.extend(ended);
        assert_eq!(stored.len(), 1, "{end:?}: one write");
        let changes = stored.pop().unwrap();
        let row = &changes.asset_locks.unwrap().asset_locks[&out_point];
        assert!(row.status.is_consumed(), "{end:?}");
        let core = changes.core.unwrap();
        assert_eq!(outpoints_of(&core.spent_utxos), coins, "{end:?}");
        assert_eq!(outpoints_of(&core.new_utxos), [change_of(&lock)], "{end:?}");
        let locked: Vec<_> = core.instant_locks_for_non_final_records.keys().collect();
        assert_eq!(locked, [&lock.txid()], "{end:?}: the change stays final");
    }
}

#[tokio::test]
async fn should_free_the_inputs_once_the_row_is_gone() {
    let (mut host, coins) = Host::holding(1).await;
    let lock = host.lock_spending(&coins, COIN, 0);
    host.locks = vec![row(&lock, AssetLockStatus::Built)];
    assert_eq!(host.load().await.outpoints().await, vec![change_of(&lock)]);

    host.locks.clear();
    let loaded = host.load().await;

    assert_eq!(loaded.outpoints().await, coins);
    assert_eq!(loaded.total().await, COIN);
}

#[tokio::test]
async fn should_release_the_other_inputs_when_a_final_transaction_takes_one() {
    let (mut host, coins) = Host::holding(2).await;
    let lock = host.lock_spending(&coins, 2 * COIN, 0);
    host.locks = vec![row(&lock, AssetLockStatus::Broadcast)];
    let loaded = host.load().await;
    assert_eq!(loaded.outpoints().await, vec![change_of(&lock)]);

    let winner = transaction_spending(coins[0], &[fixtures::core_address()], COIN - FEE);
    loaded.mine(&winner, 102).await;

    assert_eq!(loaded.outpoints().await, vec![coins[1]]);
    assert!(loaded.record(&lock.txid()).await.is_none());
}

#[tokio::test]
async fn should_stay_unchanged_when_the_lock_transaction_arrives_after_the_replay() {
    let (mut host, coins) = Host::holding(1).await;
    let lock = host.lock_spending(&coins, COIN, 0);
    host.store_change(&lock);
    host.store_bare_record(&lock, TransactionContext::Mempool);
    host.locks = vec![row(&lock, AssetLockStatus::Broadcast)];
    let loaded = host.load().await;
    let replayed = loaded.coins().await;

    see_in_mempool(&loaded.manager.wallet_manager, &lock).await;
    assert_eq!(loaded.coins().await, replayed);

    loaded.mine(&lock, 101).await;
    let mined = loaded.coins().await;
    assert_eq!(
        mined.keys().collect::<Vec<_>>(),
        replayed.keys().collect::<Vec<_>>()
    );
    assert!(mined[&change_of(&lock)].is_instantlocked);
    let record = loaded.record(&lock.txid()).await.unwrap();
    assert_eq!(record.height(), Some(101));
}

/// Past addresses no accepted lock paid, a restore from the phrase would not find the next lock.
#[tokio::test]
async fn should_not_move_the_credit_address_window_past_a_lock_that_may_never_be_accepted() {
    for (status, moves) in [
        (AssetLockStatus::Built, false),
        (AssetLockStatus::Broadcast, false),
        (AssetLockStatus::InstantSendLocked, true),
    ] {
        let (mut host, coins) = Host::holding(1).await;
        let lock = host.lock_spending(&coins, COIN, 0);
        host.locks = vec![row(&lock, status.clone())];
        let before = host.credit_pool_top();

        let loaded = host.load().await;

        assert_eq!(loaded.outpoints().await, vec![change_of(&lock)]);
        let wm = loaded.manager.wallet_manager.read().await;
        let after = credit_pool_top(&wm.info(&loaded.wallet_id).core_wallet.accounts);
        assert_eq!(after > before, moves, "{status:?}");
    }
}
