//! An asset lock that Core has not settled keeps its inputs across a load, whatever its row's
//! status is and whatever the host put back with it.

use crate::test_support::prelude::*;

use std::time::Instant;

use dashcore::blockdata::transaction::special_transaction::asset_lock::AssetLockPayload;
use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
use dashcore::ephemerealdata::chain_lock::ChainLock;
use dashcore::ephemerealdata::instant_lock::InstantLock;
use dashcore::{Address, Block, BlockHash, OutPoint, ScriptBuf, Transaction, TxIn, TxOut, Txid};
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
use dpp::prelude::AssetLockProof;
use key_wallet::managed_account::transaction_record::{TransactionDirection, TransactionRecord};
use key_wallet::test_utils::TestWalletContext;
use key_wallet::transaction_checking::TransactionType;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
use key_wallet::Utxo;
use key_wallet_manager::WalletInterface;

use crate::changeset::{ClientWalletStartState, CoreChangeSet, IdentityManagerStartState};
use crate::test_support::block_rescan::{process_block_once, see_in_mempool, transaction_spending};
use crate::test_support::core_fixtures::{owned_pubkey, signed_by};
use crate::test_support::{NoopTestEventHandler, RecordingPersister, WalletSigner};
use crate::wallet::asset_lock::restored_record::held_output_details;
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
use crate::wallet::core::core_transaction_builder;
use crate::wallet::core::stored_send::leave_out_transactions_that_cannot_confirm;

const COIN: u64 = 1_000_000;
/// Enough for a new identity at every protocol version, so a load applies a lock's spend.
const CREDIT: u64 = 650_000;
/// Less than the latest protocol version asks for.
const SMALL: u64 = 600_000;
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

    /// A mined coin of [`COIN`] in an account that gives no change to [`Self::lock_spending`].
    fn hold_in_another_account(&mut self) -> OutPoint {
        let account = self
            .ctx
            .managed_wallet
            .accounts
            .standard_bip32_accounts
            .values_mut()
            .next()
            .unwrap();
        let pool = account.managed_account_type().address_pools()[0];
        let address = pool.address_at_index(0).unwrap();
        let output = TxOut {
            value: COIN,
            script_pubkey: address.script_pubkey(),
        };
        let coin = OutPoint::new(Txid::from_byte_array([7; 32]), 0);
        let mut held = Utxo::new(coin, output, address, 100, false);
        held.is_confirmed = true;
        account.utxos.insert(coin, held);
        coin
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

    /// The next launch of a phone, from what it stored in this one. Its store knows a transaction
    /// only from `account_records`, applies the records of a round before its sweeps, and has a
    /// coin as spent once the spender is in a block, or was swept without giving the coin back.
    /// A phone lists its unconfirmed sends, another host may not.
    fn relaunched(mut self, loaded: &Loaded, lists_sends: bool) -> Self {
        let mut records = BTreeMap::new();
        let mut spent = Vec::new();
        for changes in loaded.manager.persister.stored_changesets() {
            let removed = changes.asset_locks.unwrap_or_default().removed;
            self.locks.retain(|lock| !removed.contains(&lock.out_point));
            let core = changes.core.unwrap_or_default();
            let stored = core.account_records.into_iter();
            records.extend(stored.map(|record| (record.txid, record)));
            for sweep in core.sweeps {
                let losers = sweep.txids.iter().filter_map(|txid| records.remove(txid));
                let taken = losers.flat_map(|loser| loser.transaction.input);
                spent.extend(
                    taken
                        .map(|input| input.previous_output)
                        .filter(|coin| !sweep.released_outpoints.contains(coin)),
                );
            }
        }
        for record in records.into_values() {
            if record.is_confirmed() {
                let inputs = record.transaction.input.iter();
                spent.extend(inputs.map(|input| input.previous_output));
            } else if lists_sends {
                self.sends.push(record.transaction);
            }
        }
        self.account()
            .utxos
            .retain(|outpoint, _| !spent.contains(outpoint));
        self
    }

    async fn load(&self) -> Loaded {
        self.load_on(fixtures::mock_sdk()).await
    }

    fn start_state(&self) -> (WalletId, impl Fn() -> ClientWalletStartState) {
        let wallet = self.ctx.wallet.clone();
        let wallet_info = self.ctx.managed_wallet.clone();
        let sends = self.sends.clone();
        let locks: BTreeMap<OutPoint, TrackedAssetLock> = self
            .locks
            .iter()
            .map(|lock| (lock.out_point, lock.clone()))
            .collect();
        let wallet_id = wallet.compute_wallet_id();
        let state = move || {
            let mut state = ClientWalletStartState {
                wallet: wallet.clone(),
                wallet_info: wallet_info.clone(),
                identity_manager: IdentityManagerStartState::default(),
                unused_asset_locks: BTreeMap::from([(0, locks.clone())]),
                unconfirmed_outgoing_txs: sends.clone(),
                dashpay_backfill: Default::default(),
                funding_issuance_floors: Default::default(),
            };
            // No coin rows, so only the lock transactions leave the list.
            leave_out_transactions_that_cannot_confirm(&mut state, &[], &[], &BTreeMap::new(), 0);
            state
        };
        (wallet_id, state)
    }

    async fn load_on(&self, sdk: Arc<dash_sdk::Sdk>) -> Loaded {
        let (wallet_id, state) = self.start_state();
        let persister = RecordingPersister::new().loading(move || ClientStartState {
            wallets: BTreeMap::from([(wallet_id, state())]),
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
        self.stored(|core| !core.account_records.is_empty()).await
    }

    /// The first changeset the event adapter stores that is `wanted`.
    async fn stored(&self, wanted: impl Fn(&CoreChangeSet) -> bool) -> CoreChangeSet {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let stored = self.manager.persister.stored_changesets();
            let mut core = stored.into_iter().filter_map(|changes| changes.core);
            if let Some(core) = core.find(&wanted) {
                return core;
            }
            assert!(Instant::now() < deadline, "nothing like it is stored");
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

fn small_row(transaction: &Transaction, status: AssetLockStatus) -> TrackedAssetLock {
    TrackedAssetLock {
        amount: SMALL,
        ..row(transaction, status)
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

/// The host has the coin of an accepted lock as spent, so the load restores neither of them.
/// The coin's own block can still arrive, before the lock's.
#[tokio::test]
async fn should_not_credit_the_coin_of_an_accepted_lock_when_its_block_arrives_after_the_load() {
    for status in [
        AssetLockStatus::InstantSendLocked,
        AssetLockStatus::ChainLocked,
        AssetLockStatus::RecoveredFromChain,
        AssetLockStatus::Consumed,
    ] {
        let (mut host, coins) = Host::holding(1).await;
        let funding = host.account().transactions()[&coins[0].txid]
            .transaction
            .clone();
        let lock = host.lock_spending(&coins, COIN, 0);
        host.account().utxos.clear();
        host.account().transactions_mut().clear();
        host.store_change(&lock);
        host.locks = vec![row(&lock, status.clone())];

        let loaded = host.load().await;
        assert_eq!(loaded.total().await, CHANGE, "{status:?}");
        for (transaction, height) in [(&funding, 101), (&lock, 102)] {
            loaded.mine(transaction, height).await;

            assert_eq!(
                loaded.outpoints().await,
                [change_of(&lock)],
                "{status:?} {height}"
            );
        }
    }
}

/// `locks` locks that the network has not taken spend one shared coin and a coin of their own each,
/// and the host has all of them as spent. After the load other transactions take the coins that are
/// not shared, so no lock can confirm. Then the block of the shared coin arrives.
async fn assert_the_shared_coin_of_lost_locks_is_free(locks: usize) {
    for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
        let (mut host, coins) = Host::holding(locks).await;
        let own_address = [host.ctx.receive_address.clone()];
        let change = host.change_address();
        let source = OutPoint::new(Txid::from_byte_array([9; 32]), 0);
        let payment = transaction_spending(source, &[change], COIN);
        let shared = OutPoint::new(payment.txid(), 0);
        for (nonce, coin) in (0..).zip(&coins) {
            let lock = host.lock_spending(&[*coin, shared], 2 * COIN, nonce);
            host.locks.push(row(&lock, status.clone()));
        }
        host.account().utxos.clear();
        host.account().transactions_mut().clear();

        let loaded = host.load().await;
        for (height, coin) in (102..).zip(&coins) {
            let winner = transaction_spending(*coin, &own_address, COIN - FEE);
            loaded.mine(&winner, height).await;
        }
        assert!(!loaded.outpoints().await.contains(&shared), "{status:?}");
        loaded.mine(&payment, 110).await;

        assert!(loaded.outpoints().await.contains(&shared), "{status:?}");
    }
}

#[tokio::test]
async fn should_credit_the_coin_a_lock_did_not_lose_when_its_block_arrives() {
    assert_the_shared_coin_of_lost_locks_is_free(1).await;
}

#[tokio::test]
async fn should_credit_the_coin_two_lost_locks_shared_when_its_block_arrives() {
    assert_the_shared_coin_of_lost_locks_is_free(2).await;
}

/// The load applies another transaction on the lock's coin, and that one loses its second coin to a
/// final transaction. The first coin is free then, unless the network took the lock.
#[tokio::test]
async fn should_free_the_coin_of_a_lost_lock_when_the_transaction_that_took_it_is_dropped() {
    for (status, taken_by_a_lock, freed) in [
        (AssetLockStatus::Built, true, true),
        (AssetLockStatus::Built, false, true),
        (AssetLockStatus::Broadcast, false, true),
        (AssetLockStatus::InstantSendLocked, false, false),
    ] {
        let case = format!("{status:?}, taken by a lock: {taken_by_a_lock}");
        let (mut host, coins) = Host::holding(2).await;
        let lost = host.lock_spending(&coins[..1], COIN, 0);
        host.locks = vec![row(&lost, status)];
        let mut taker = host.lock_spending(&coins, 2 * COIN, 1);
        if taken_by_a_lock {
            host.locks.push(row(&taker, AssetLockStatus::Broadcast));
        } else {
            taker.version = 1;
            taker.special_transaction_payload = None;
            host.sends = vec![taker.clone()];
        }
        let loaded = host.load().await;
        assert_eq!(loaded.outpoints().await, [change_of(&taker)], "{case}");

        let winner = transaction_spending(coins[1], &[fixtures::core_address()], COIN - FEE);
        loaded.mine(&winner, 102).await;

        let free = if freed { &coins[..1] } else { &[] };
        assert_eq!(loaded.outpoints().await, free, "{case}");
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
    use AssetLockStatus::{Broadcast, Built, InstantSendLocked};
    for statuses in [[Built, Built], [Broadcast, InstantSendLocked]] {
        let mut orders = BTreeSet::new();
        for nonce in 0..256 {
            let (mut host, coins) = Host::holding(1).await;
            let first = host.lock_spending(&coins, 2 * COIN, 0);
            let second = host.lock_spending(&[change_of(&first)], 2 * COIN - CREDIT - FEE, nonce);
            if !orders.insert(first.txid() < second.txid()) {
                continue;
            }
            host.locks = vec![
                row(&first, statuses[0].clone()),
                row(&second, statuses[1].clone()),
            ];

            let loaded = host.load().await;

            assert_eq!(
                loaded.outpoints().await,
                [change_of(&second)],
                "{statuses:?}"
            );
            if orders.len() == 2 {
                break;
            }
        }
        assert_eq!(orders.len(), 2, "both txid orders ran");
    }
}

/// Two locks on one coin: what a wallet loaded before this replay existed could build.
#[tokio::test]
async fn should_give_a_contested_input_to_the_lock_the_network_took() {
    let mut orders = BTreeSet::new();
    for nonce in 1..64 {
        let (mut host, coins) = Host::holding(1).await;
        let dead = host.lock_spending(&coins, COIN, 0);
        let locked = host.lock_spending(&coins, COIN, nonce);
        let rows = [
            row(&dead, AssetLockStatus::Broadcast),
            row(&locked, AssetLockStatus::Consumed),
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

/// A lock that was never sent loses to one that was, whichever txid is lower.
#[tokio::test]
async fn should_give_a_contested_input_to_the_lock_that_was_sent() {
    let mut orders = BTreeSet::new();
    for nonce in 0..64 {
        let (mut host, coins) = Host::holding(2).await;
        let built = host.lock_spending(&coins[..1], COIN, nonce);
        let sent = host.lock_spending(&coins, 2 * COIN, 0);
        if !orders.insert(built.txid() < sent.txid()) {
            continue;
        }
        host.locks = vec![
            row(&built, AssetLockStatus::Built),
            row(&sent, AssetLockStatus::Broadcast),
        ];

        let loaded = host.load().await;

        assert_eq!(loaded.outpoints().await, [change_of(&sent)]);
        if orders.len() == 2 {
            break;
        }
    }
    assert_eq!(orders.len(), 2, "both key orders ran");
}

/// A sent or used lock gets its last input only from another lock. It still goes before a worse lock
/// that has all its inputs from the start: one that was never sent, or any the network did not take
/// when it took this one.
#[tokio::test]
async fn should_keep_a_contested_input_for_a_better_lock_that_waits_for_another() {
    for (better_status, worse_status) in [
        (AssetLockStatus::Broadcast, AssetLockStatus::Built),
        (AssetLockStatus::Consumed, AssetLockStatus::Built),
        (AssetLockStatus::Consumed, AssetLockStatus::Broadcast),
    ] {
        let mut orders = BTreeSet::new();
        for nonce in 0..256 {
            let (mut host, coins) = Host::holding(2).await;
            let parent = host.lock_spending(&coins[1..], COIN, 0);
            let inputs = [coins[0], change_of(&parent)];
            let better = host.lock_spending(&inputs, COIN + CHANGE, nonce);
            let worse = host.lock_spending(&coins[..1], COIN, 0);
            let ids = [&parent, &better, &worse].map(|lock| lock.txid());
            let order = [ids[0] < ids[1], ids[1] < ids[2], ids[0] < ids[2]];
            if !orders.insert(order) {
                continue;
            }
            host.locks = vec![
                row(&parent, AssetLockStatus::Broadcast),
                row(&better, better_status.clone()),
                row(&worse, worse_status.clone()),
            ];

            let loaded = host.load().await;

            assert_eq!(
                loaded.outpoints().await,
                [change_of(&better)],
                "{better_status:?} {worse_status:?} {order:?}"
            );
            if orders.len() == 6 {
                break;
            }
        }
        assert_eq!(orders.len(), 6, "every order of the three txids ran");
    }
}

/// The network cannot take a lock without the locks whose change it spends, up the whole chain. So
/// the first of them wins the coin whatever its own row says.
#[tokio::test]
async fn should_give_a_contested_input_to_the_lock_a_settled_one_was_built_on() {
    use AssetLockStatus::{Broadcast, Built, Consumed};
    for (parent_status, rival_status) in [
        (Built, Built),
        (Built, Broadcast),
        (Broadcast, Built),
        (Broadcast, Broadcast),
    ] {
        let mut orders = BTreeSet::new();
        for nonce in 1..256 {
            let (mut host, coins) = Host::holding(3).await;
            let first = host.lock_spending(&coins[2..], COIN, 0);
            let inputs = [coins[1], change_of(&first)];
            let second = host.lock_spending(&inputs, COIN + CHANGE, 0);
            let inputs = [coins[0], change_of(&second)];
            let settled = host.lock_spending(&inputs, COIN + CHANGE + CHANGE, 0);
            let rival = host.lock_spending(&coins[2..], COIN, nonce);
            if !orders.insert(first.txid() < rival.txid()) {
                continue;
            }
            host.locks = vec![
                row(&first, parent_status.clone()),
                row(&second, parent_status.clone()),
                row(&settled, Consumed),
                row(&rival, rival_status.clone()),
            ];

            let loaded = host.load().await;

            assert_eq!(
                loaded.outpoints().await,
                [change_of(&settled)],
                "{parent_status:?} {rival_status:?}"
            );
            if orders.len() == 2 {
                break;
            }
        }
        assert_eq!(orders.len(), 2, "both txid orders ran");
    }
}

/// The host has the inputs of a lock the network took as spent, but the load applies the send that
/// made one of them again, and that credits the coin. A dead lock on this coin has all its inputs
/// then, and the settled one has not.
#[tokio::test]
async fn should_keep_the_change_of_a_send_spent_when_a_settled_lock_took_it() {
    use AssetLockStatus::{Broadcast, Built};
    for status in [
        AssetLockStatus::InstantSendLocked,
        AssetLockStatus::ChainLocked,
        AssetLockStatus::RecoveredFromChain,
        AssetLockStatus::Consumed,
    ] {
        for dead_status in [None, Some(Built), Some(Broadcast)] {
            let (mut host, coins) = Host::holding(2).await;
            let change = host.change_address();
            let send = transaction_spending(coins[1], &[change], COIN - FEE);
            let spent_change = OutPoint::new(send.txid(), 0);
            let lock = host.lock_spending(&[coins[0], spent_change], 2 * COIN, 0);
            let dead = host.lock_spending(&[spent_change], COIN - FEE, 0);
            host.account().utxos.remove(&coins[0]);
            host.store_change(&lock);
            // No proof: a used lock keeps none.
            host.locks = vec![row(&lock, status.clone())];
            host.locks
                .extend(dead_status.clone().map(|status| row(&dead, status)));
            host.sends = vec![send.clone()];

            let loaded = host.load().await;
            assert_eq!(
                loaded.outpoints().await,
                [change_of(&lock)],
                "{status:?} {dead_status:?}, loaded"
            );
            assert_eq!(
                loaded.total().await,
                2 * COIN - CREDIT - FEE,
                "{status:?} {dead_status:?}"
            );

            loaded.mine(&send, 101).await;
            assert_eq!(
                loaded.outpoints().await,
                [change_of(&lock)],
                "{status:?} {dead_status:?}, the send is mined"
            );
        }
    }
}

/// Another transaction took one input of a lock the network never took, so nothing may hold the
/// other one, the change of a send the load applies again.
#[tokio::test]
async fn should_leave_the_change_of_a_send_free_when_the_lock_on_it_lost_its_other_input() {
    for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
        let (mut host, coins) = Host::holding(2).await;
        let change = host.change_address();
        let send = transaction_spending(coins[1], &[change], COIN - FEE);
        let free_change = OutPoint::new(send.txid(), 0);
        let lock = host.lock_spending(&[coins[0], free_change], 2 * COIN, 0);
        // A block gave the first coin to a transaction from another device.
        host.account().utxos.remove(&coins[0]);
        host.locks = vec![row(&lock, status.clone())];
        host.sends = vec![send.clone()];

        let loaded = host.load().await;
        assert_eq!(loaded.outpoints().await, [free_change], "{status:?}");

        loaded.mine(&send, 101).await;
        assert_eq!(
            loaded.outpoints().await,
            [free_change],
            "{status:?}, the send is mined"
        );
        assert_eq!(loaded.total().await, COIN - FEE, "{status:?}");
    }
}

/// The same with another lock in place of the send: the host never heard that the network took it.
#[tokio::test]
async fn should_keep_the_change_of_a_broadcast_lock_spent_when_a_settled_lock_took_it() {
    let (mut host, coins) = Host::holding(2).await;
    let first = host.lock_spending(&coins[1..], COIN, 0);
    let second = host.lock_spending(&[coins[0], change_of(&first)], COIN + CHANGE, 0);
    host.account().utxos.remove(&coins[0]);
    host.store_change(&second);
    host.locks = vec![
        row(&first, AssetLockStatus::Broadcast),
        row(&second, AssetLockStatus::Consumed),
    ];

    let loaded = host.load().await;

    assert_eq!(loaded.outpoints().await, [change_of(&second)]);
}

/// The same when the wallet's own record says that the second lock is settled: the load does not
/// apply that one, only the first.
#[tokio::test]
async fn should_keep_the_change_of_a_lock_spent_when_a_recorded_lock_took_it() {
    for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
        for in_a_block in [false, true] {
            let (mut host, coins) = Host::holding(2).await;
            let first = host.lock_spending(&coins[1..], COIN, 0);
            let second = host.lock_spending(&[coins[0], change_of(&first)], COIN + CHANGE, 0);
            let context = if in_a_block {
                in_block(101)
            } else {
                TransactionContext::InstantSend(InstantLock {
                    txid: second.txid(),
                    ..InstantLock::default()
                })
            };
            host.store_bare_record(&second, context);
            host.account().utxos.remove(&coins[0]);
            host.store_change(&second);
            host.locks = vec![
                row(&first, status.clone()),
                row(&second, AssetLockStatus::Broadcast),
            ];

            let loaded = host.load().await;
            assert_eq!(
                loaded.outpoints().await,
                [change_of(&second)],
                "{status:?} in a block: {in_a_block}"
            );

            loaded.mine(&first, 101).await;
            assert_eq!(
                loaded.outpoints().await,
                [change_of(&second)],
                "{status:?} in a block: {in_a_block}, the first is mined"
            );
        }
    }
}

/// The settled lock waits for the change of the other one. Its coins are in two accounts and it has
/// no change, so if it were applied with the first coin alone, the account of the second would not
/// hear that this coin is spent.
#[tokio::test]
async fn should_not_apply_a_settled_lock_before_the_lock_that_gives_it_a_coin() {
    let (mut host, coins) = Host::holding(1).await;
    let first = host.lock_spending(&coins, COIN, 0);
    let coin = host.hold_in_another_account();
    let mut second = host.lock_spending(&[coin, change_of(&first)], COIN + CHANGE, 0);
    second.output.truncate(1);
    host.locks = vec![
        row(&first, AssetLockStatus::Broadcast),
        row(&second, AssetLockStatus::InstantSendLocked),
    ];

    let loaded = host.load().await;

    assert!(loaded.outpoints().await.is_empty());
    assert_eq!(loaded.total().await, 0);
}

/// Both locks have only some of their inputs left. The second one spent coins of two accounts and has
/// no change, so when it goes first, the account that gets the change of the first one does not know
/// that this change is spent.
#[tokio::test]
async fn should_keep_the_change_between_two_locks_spent_when_it_is_in_another_account() {
    for status in [AssetLockStatus::Broadcast, AssetLockStatus::ChainLocked] {
        let mut orders = BTreeSet::new();
        for nonce in 0..256 {
            let (mut host, coins) = Host::holding(2).await;
            let change = host.change_address();
            let send = transaction_spending(coins[1], &[change], COIN - FEE);
            let inputs = [coins[0], OutPoint::new(send.txid(), 0)];
            let first = host.lock_spending(&inputs, 2 * COIN, nonce);
            let coin = host.hold_in_another_account();
            let mut second = host.lock_spending(&[coin, change_of(&first)], 2 * COIN, 0);
            second.output.truncate(1);
            if !orders.insert(first.txid() < second.txid()) {
                continue;
            }
            host.account().utxos.remove(&coins[0]);
            host.locks = vec![
                row(&first, status.clone()),
                row(&second, AssetLockStatus::Consumed),
            ];
            host.sends = vec![send];

            let loaded = host.load().await;

            assert!(loaded.outpoints().await.is_empty(), "{status:?}");
            assert_eq!(loaded.total().await, 0, "{status:?}");
            if orders.len() == 2 {
                break;
            }
        }
        assert_eq!(orders.len(), 2, "both txid orders ran");
    }
}

/// Each of the locks also spent the change of a send, and the second one the change of the first.
/// Applying the first credits that change, whichever of them goes first.
#[tokio::test]
async fn should_keep_the_change_between_two_settled_locks_spent() {
    let mut orders = BTreeSet::new();
    for nonce in 0..64 {
        let (mut host, coins) = Host::holding(4).await;
        let changes = [host.change_address(), host.change_address()];
        let sends = [0, 1].map(|i| transaction_spending(coins[2 + i], &changes[i..=i], COIN - FEE));
        let [first_change, second_change] =
            [&sends[0], &sends[1]].map(|send| OutPoint::new(send.txid(), 0));
        let first = host.lock_spending(&[coins[0], first_change], 2 * COIN, 0);
        let inputs = [coins[1], second_change, change_of(&first)];
        let second = host.lock_spending(&inputs, 3 * COIN, nonce);
        if !orders.insert(first.txid() < second.txid()) {
            continue;
        }
        host.account()
            .utxos
            .retain(|outpoint, _| coins[2..].contains(outpoint));
        host.store_change(&second);
        host.locks = [&first, &second]
            .map(|lock| row(lock, AssetLockStatus::Consumed))
            .to_vec();
        host.sends = sends.to_vec();

        let loaded = host.load().await;
        assert_eq!(loaded.outpoints().await, [change_of(&second)]);

        loaded.mine(&first, 101).await;
        assert_eq!(loaded.outpoints().await, [change_of(&second)]);
        if orders.len() == 2 {
            break;
        }
    }
    assert_eq!(orders.len(), 2, "both key orders ran");
}

/// One row is enough to say that the network took the transaction, so it still beats a dead lock on
/// the same coin.
#[tokio::test]
async fn should_use_the_status_of_any_row_that_shares_the_transaction() {
    for used_vout in [0, 1] {
        let (mut host, coins) = Host::holding(1).await;
        // Without the status the lower txid goes first.
        let mut locks = [0, 1].map(|nonce| host.lock_spending(&coins, COIN, nonce));
        locks.sort_by_key(|lock| lock.txid());
        let [dead, lock] = locks;
        host.locks = [0, 1]
            .map(|vout| TrackedAssetLock {
                out_point: OutPoint::new(lock.txid(), vout),
                ..row(
                    &lock,
                    if vout == used_vout {
                        AssetLockStatus::Consumed
                    } else {
                        AssetLockStatus::Broadcast
                    },
                )
            })
            .to_vec();
        host.locks.push(row(&dead, AssetLockStatus::Broadcast));

        let loaded = host.load().await;

        assert_eq!(loaded.outpoints().await, [change_of(&lock)], "{used_vout}");
    }
}

/// The replay is not news from the network: the row alone, even with a proof, does not say that
/// the store has to change.
#[tokio::test]
async fn should_not_store_a_replayed_lock_before_the_network_reports_it() {
    let (mut host, coins) = Host::holding(1).await;
    let lock = host.lock_spending(&coins, COIN, 0);
    for row in [
        row(&lock, AssetLockStatus::Built),
        row(&lock, AssetLockStatus::Broadcast),
        proven_row(&lock, AssetLockStatus::InstantSendLocked),
    ] {
        host.locks = vec![row];
        let loaded = host.load().await;

        loaded.mine(&lock, 101).await;

        let first = loaded.first_stored_transaction().await;
        assert!(first.account_records[0].is_confirmed());
        assert_eq!(outpoints_of(&first.spent_utxos)[0], coins[0]);
        assert_eq!(outpoints_of(&first.new_utxos)[0], change_of(&lock));
    }
}

/// A host that left `left_out` of the `coins` inputs of an accepted lock out of the load, with the
/// transaction that made the coins and the lock.
async fn host_that_left_inputs_out(
    coins: usize,
    left_out: usize,
) -> (Host, Transaction, Transaction) {
    let (mut host, inputs) = Host::holding(coins).await;
    let funding = host.account().transactions()[&inputs[0].txid]
        .transaction
        .clone();
    let own_key = owned_pubkey(&host.ctx.managed_wallet, &host.ctx.receive_address);
    let unsigned = host.lock_spending(&inputs, COIN * coins as u64, 0);
    let lock = (0..coins).fold(unsigned, |lock, index| signed_by(lock, index, &own_key));
    for coin in &inputs[..left_out] {
        host.account().utxos.remove(coin);
    }
    host.account().transactions_mut().clear();
    host.store_change(&lock);
    host.locks = vec![proven_row(&lock, AssetLockStatus::InstantSendLocked)];
    (host, funding, lock)
}

/// The amounts `core` stores for `transaction`.
fn amounts_of(core: &CoreChangeSet, transaction: &Transaction) -> Vec<i64> {
    let rows = core
        .accounting()
        .filter(|row| row.txid == transaction.txid());
    rows.map(|row| row.net_amount).collect()
}

/// The host leaves a spent coin out of the load, so the wallet counts only the change of the lock
/// that spent it. The host has the right amount already and must keep it.
#[tokio::test]
async fn should_not_store_an_amount_for_a_lock_whose_input_the_load_left_out() {
    for (coins, left_out) in [(1, 1), (2, 2), (2, 1)] {
        let (host, funding, lock) = host_that_left_inputs_out(coins, left_out).await;

        let loaded = host.load().await;
        loaded.mine(&lock, 101).await;

        let names_the_lock =
            |core: &CoreChangeSet| core.records.iter().any(|r| r.txid == lock.txid());
        let mined = loaded.stored(names_the_lock).await;
        assert!(
            amounts_of(&mined, &lock).is_empty(),
            "{left_out} of {coins} left out: {:?}",
            amounts_of(&mined, &lock)
        );

        // The wallet learns the value of the input once it sees the coin's transaction again.
        loaded.mine(&funding, 100).await;
        let corrected = loaded
            .stored(|core| !amounts_of(core, &lock).is_empty())
            .await;
        assert_eq!(
            amounts_of(&corrected, &lock),
            [-((CREDIT + FEE) as i64)],
            "{left_out} of {coins} left out"
        );
    }
}

/// A rescan sees the coin before the lock. The claim keeps the coin out of the balance, and the
/// wallet still learns what the lock spent.
#[tokio::test]
async fn should_store_the_amount_of_a_lock_when_a_rescan_sees_its_coin_first() {
    for (coins, left_out) in [(1, 1), (2, 2), (2, 1)] {
        let (host, funding, lock) = host_that_left_inputs_out(coins, left_out).await;

        let loaded = host.load().await;
        loaded.mine(&funding, 100).await;
        assert_eq!(
            loaded.outpoints().await,
            [change_of(&lock)],
            "{left_out} of {coins} left out"
        );
        loaded.mine(&lock, 101).await;

        let stored = loaded
            .stored(|core| !amounts_of(core, &lock).is_empty())
            .await;
        assert_eq!(
            amounts_of(&stored, &lock),
            [-((CREDIT + FEE) as i64)],
            "{left_out} of {coins} left out"
        );
    }
}

#[tokio::test]
async fn should_report_nothing_about_a_replayed_lock_when_the_load_fails_after_it() {
    let (mut host, coins) = Host::holding(1).await;
    let lock = host.lock_spending(&coins, COIN, 0);
    host.locks = vec![proven_row(&lock, AssetLockStatus::InstantSendLocked)];
    let (other, _) = Host::holding(1).await;
    let (wallet_id, state) = host.start_state();
    let (_, other_state) = other.start_state();
    let persister = RecordingPersister::new().loading(move || ClientStartState {
        wallets: BTreeMap::from([
            (wallet_id, state()),
            // The last wallet is stored under an id that is not its own.
            ([0xFF; 32], other_state()),
        ]),
        ..Default::default()
    });
    let manager = PlatformWalletManager::new(
        fixtures::mock_sdk(),
        Arc::new(persister),
        Arc::new(NoopTestEventHandler),
    );
    let mut events = manager.wallet_manager.read().await.subscribe_events();

    manager.load_from_persistor().await.unwrap_err();

    assert!(events.try_recv().is_err(), "no event");
    assert!(manager.persister.stored_changesets().is_empty());
}

/// The replay does not know whether the network has the lock, so its change waits like any other
/// coin that is not final.
#[tokio::test]
async fn should_not_spend_the_change_of_a_replayed_lock_before_the_network_settles_it() {
    let (mut host, coins) = Host::holding(1).await;
    let lock = host.lock_spending(&coins, COIN, 0);
    host.locks = vec![proven_row(&lock, AssetLockStatus::InstantSendLocked)];
    let signer = WalletSigner::for_wallet(host.ctx.wallet.clone());
    let loaded = host.load().await;
    let wallet = loaded.manager.registered_wallet(&loaded.wallet_id).await;
    let pay = || {
        let payment = core_transaction_builder().add_output(&fixtures::core_address(), CHANGE / 2);
        wallet
            .core()
            .finalize_transaction(payment, &[AccountTypePreference::BIP44], 0, &signer)
    };

    assert!(matches!(
        pay().await,
        Err(PlatformWalletError::CoreFundsAwaitingFinality { waiting: CHANGE })
    ));

    let instant_lock = InstantLock {
        txid: lock.txid(),
        ..InstantLock::default()
    };
    let mut wm = loaded.manager.wallet_manager.write().await;
    wm.process_mempool_transaction(&lock, Some(instant_lock))
        .await;
    drop(wm);
    assert_eq!(
        pay().await.unwrap().transaction().input[0].previous_output,
        change_of(&lock)
    );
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
    }
}

/// The ChainLock of the lock's block drops the record that says what the lock spent.
#[tokio::test]
async fn should_store_the_whole_input_of_a_lock_that_ends_after_its_block_is_final() {
    let (mut host, coins) = Host::holding(1).await;
    let lock = host.lock_spending(&coins, COIN, 0);
    let row = row(&lock, AssetLockStatus::Broadcast);
    let out_point = row.out_point;
    host.locks = vec![row];
    let input = host.account().utxos[&coins[0]].txout.clone();
    let loaded = host.load().await;
    loaded.mine(&lock, 200).await;
    let mut wm = loaded.manager.wallet_manager.write().await;
    let info = wm.get_wallet_info_mut(&loaded.wallet_id).unwrap();
    info.apply_chain_lock(ChainLock::dummy(200));
    drop(wm);
    assert_eq!(
        loaded.record(&lock.txid()).await.is_none(),
        cfg!(not(feature = "keep-finalized-transactions"))
    );
    let wallet = loaded.manager.registered_wallet(&loaded.wallet_id).await;

    wallet
        .asset_locks()
        .consume_asset_lock(&out_point)
        .await
        .unwrap();

    let stored = loaded.manager.persister.stored_changesets();
    let end = stored
        .into_iter()
        .find(|changes| changes.asset_locks.is_some());
    let core = end.unwrap().core.unwrap();
    assert_eq!(outpoints_of(&core.spent_utxos), coins);
    assert_eq!(core.spent_utxos[0].txout, input);
}

/// The next load applies a lock only while the host has all its inputs unspent. So the first news
/// of either lock has to take the coins of both to the store.
#[tokio::test]
async fn should_store_the_coins_of_every_linked_lock_with_the_first_news_of_one() {
    for heard in ["parent", "child"] {
        let (mut host, coins) = Host::holding(2).await;
        let parent = host.lock_spending(&coins[..1], COIN, 0);
        let child = host.lock_spending(&[change_of(&parent), coins[1]], CHANGE + COIN, 0);
        host.locks = [&parent, &child]
            .map(|lock| row(lock, AssetLockStatus::Broadcast))
            .to_vec();
        let loaded = host.load().await;
        assert_eq!(loaded.outpoints().await, [change_of(&child)]);

        let mined = if heard == "parent" { &parent } else { &child };
        loaded.mine(mined, 200).await;

        let core = loaded.first_stored_transaction().await;
        let spent = BTreeSet::from_iter(outpoints_of(&core.spent_utxos));
        assert_eq!(
            spent,
            BTreeSet::from([coins[0], coins[1], change_of(&parent)]),
            "the {heard} is mined"
        );
        assert!(
            outpoints_of(&core.new_utxos).contains(&change_of(&child)),
            "the {heard} is mined"
        );
    }
}

/// The block of the coin a replayed lock took. A store keeps that coin as spent, because the wallet
/// does not credit it, so it needs the lock's change in the same write: the next load does not apply
/// a lock whose input is spent.
#[tokio::test]
async fn should_store_the_coins_of_a_replayed_lock_with_the_block_of_the_coin_it_took() {
    let (mut host, coins) = Host::holding(1).await;
    let change = host.change_address();
    let send = transaction_spending(coins[0], &[change], COIN - FEE);
    host.ctx
        .check_transaction(&send, TransactionContext::Mempool)
        .await;
    let coin = OutPoint::new(send.txid(), 0);
    let lock = host.lock_spending(&[coin], COIN - FEE, 0);
    host.locks = vec![row(&lock, AssetLockStatus::Broadcast)];
    let loaded = host.load().await;
    assert_eq!(loaded.outpoints().await, [change_of(&lock)]);

    loaded.mine(&send, 200).await;

    let core = loaded.first_stored_transaction().await;
    assert!(core.records.iter().any(|record| record.txid == send.txid()));
    assert!(outpoints_of(&core.spent_utxos).contains(&coin));
    assert_eq!(outpoints_of(&core.new_utxos), [change_of(&lock)]);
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

/// The app was closed before the phone stored the lock's transaction, and the payment that took one
/// of its coins came from another device on the same phrase.
#[tokio::test]
async fn should_not_offer_a_phone_the_input_another_transaction_took_from_a_replayed_lock() {
    for (host_kind, lists_sends) in [("phone", true), ("host without a list", false)] {
        for mined in [true, false] {
            let (mut host, coins) = Host::holding(2).await;
            let lock = host.lock_spending(&coins, 2 * COIN, 0);
            host.locks = vec![row(&lock, AssetLockStatus::Built)];
            let loaded = host.load().await;

            let winner = transaction_spending(coins[0], &[fixtures::core_address()], COIN - FEE);
            if mined {
                loaded.mine(&winner, 102).await;
            } else {
                let instant_lock = InstantLock {
                    txid: winner.txid(),
                    ..InstantLock::default()
                };
                let mut wm = loaded.manager.wallet_manager.write().await;
                wm.process_mempool_transaction(&winner, Some(instant_lock))
                    .await;
            }
            loaded.stored(|core| !core.sweeps.is_empty()).await;

            let next = host.relaunched(&loaded, lists_sends).load().await;
            assert_eq!(
                next.outpoints().await,
                vec![coins[1]],
                "{host_kind}, mined: {mined}"
            );
        }
    }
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

/// It may not be sent: whether it is large enough depends on the version the network runs.
#[tokio::test]
async fn should_only_lock_the_coins_of_a_small_lock_that_was_never_sent() {
    let (mut host, coins) = Host::holding(2).await;
    let lock = host.lock_spending(&coins, 2 * COIN, 0);
    host.locks = vec![small_row(&lock, AssetLockStatus::Built)];

    let loaded = host.load().await;

    assert_eq!(loaded.outpoints().await, coins);
    assert!(loaded.coins().await.values().all(|coin| coin.is_locked));
    assert!(loaded.record(&lock.txid()).await.is_none());
    let wallet = loaded.manager.registered_wallet(&loaded.wallet_id).await;
    assert_eq!(wallet.balance().locked(), 2 * COIN);
    assert_eq!(wallet.balance().confirmed(), 0);
    assert!(loaded.manager.persister.stored_changesets().is_empty());

    // Sent after all, by this wallet or by an app that ended before it wrote that down.
    loaded.mine(&lock, 101).await;
    assert_eq!(loaded.outpoints().await, vec![change_of(&lock)]);
    assert!(!loaded.coins().await[&change_of(&lock)].is_locked);
}

#[tokio::test]
async fn should_apply_a_small_lock_that_left_a_trace_of_being_sent() {
    for trace in ["status", "record", "change", "spender"] {
        let (mut host, coins) = Host::holding(1).await;
        let lock = host.lock_spending(&coins, 2 * COIN, 0);
        let mut status = AssetLockStatus::Built;
        let mut held = change_of(&lock);
        match trace {
            "status" => status = AssetLockStatus::Broadcast,
            "record" => host.store_bare_record(&lock, TransactionContext::Mempool),
            "change" => host.store_change(&lock),
            _ => {
                let total = 2 * COIN - CREDIT - FEE;
                let spender = host.lock_spending(&[change_of(&lock)], total, 1);
                held = change_of(&spender);
                host.locks.push(row(&spender, AssetLockStatus::Built));
            }
        }
        host.locks.push(small_row(&lock, status));

        let loaded = host.load().await;

        assert_eq!(loaded.outpoints().await, vec![held], "{trace}");
        assert!(loaded.record(&lock.txid()).await.is_some(), "{trace}");
    }
}

/// A host lists the transaction among its unconfirmed sends when it has a row of it. Replayed there,
/// it would go out before anyone asked the network whether the lock is large enough.
#[tokio::test]
async fn should_not_send_a_small_lock_that_the_host_lists_as_a_send() {
    for has_record in [true, false] {
        let (mut host, coins) = Host::holding(1).await;
        let lock = host.lock_spending(&coins, COIN, 0);
        host.locks = vec![small_row(&lock, AssetLockStatus::Built)];
        host.sends = vec![lock.clone()];
        if has_record {
            host.store_bare_record(&lock, TransactionContext::Mempool);
        }

        let loaded = host.load().await;

        assert_eq!(loaded.manager.pending_resends_manager.waiting(), 0);
        assert_eq!(loaded.record(&lock.txid()).await.is_some(), has_record);
        if has_record {
            assert_eq!(loaded.outpoints().await, vec![change_of(&lock)]);
        } else {
            assert_eq!(loaded.outpoints().await, coins);
            assert!(loaded.coins().await[&coins[0]].is_locked);
        }
    }
}

/// A prerelease of 5.2 stored the change of a lock it had only built, and its inputs as spent.
#[tokio::test]
async fn should_not_take_change_that_is_not_final_for_a_sign_that_a_small_lock_was_sent() {
    let (mut host, coins) = Host::holding(1).await;
    let lock = host.lock_spending(&coins, 2 * COIN, 0);
    host.store_change(&lock);
    let change = host.account().utxos.get_mut(&change_of(&lock)).unwrap();
    change.is_instantlocked = false;
    host.account().utxos.remove(&coins[0]);
    let small = small_row(&lock, AssetLockStatus::Built);
    host.locks = vec![small.clone()];

    let loaded = host.load().await;

    let wm = loaded.manager.wallet_manager.read().await;
    let unsent = &wm.info(&loaded.wallet_id).unsent_locks;
    assert!(
        unsent.contains_key(&small.out_point),
        "the catch-up decides"
    );
}

#[tokio::test]
async fn should_leave_the_coins_of_a_small_lock_that_lost_an_input_free() {
    let (mut host, coins) = Host::holding(2).await;
    let lock = host.lock_spending(&coins, 2 * COIN, 0);
    host.locks = vec![small_row(&lock, AssetLockStatus::Built)];
    host.account().utxos.remove(&coins[0]);

    let loaded = host.load().await;

    assert_eq!(loaded.outpoints().await, vec![coins[1]]);
    assert!(!loaded.coins().await[&coins[1]].is_locked);
}

/// A store that took the coin as spent would not offer it again once the lock is given up.
#[tokio::test]
async fn should_not_store_the_coin_of_a_small_lock_as_spent_with_news_of_its_parent() {
    let (mut host, coins) = Host::holding(1).await;
    let parent = host.lock_spending(&coins, 2 * COIN, 0);
    let small = host.lock_spending(&[change_of(&parent)], 2 * COIN - CREDIT - FEE, 1);
    host.locks = vec![
        row(&parent, AssetLockStatus::Broadcast),
        small_row(&small, AssetLockStatus::Built),
    ];
    let loaded = host.load().await;
    assert!(loaded.coins().await[&change_of(&parent)].is_locked);

    loaded.mine(&parent, 101).await;
    let stored = loaded.first_stored_transaction().await;

    let spent = outpoints_of(&stored.spent_utxos);
    assert!(spent.contains(&coins[0]) && !spent.contains(&change_of(&parent)));
    assert!(outpoints_of(&stored.new_utxos).contains(&change_of(&parent)));
    assert!(loaded.coins().await[&change_of(&parent)].is_locked);
}
