//! Which of a store's unconfirmed transactions can never confirm.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

use dashcore::{OutPoint, Transaction, Txid};
use key_wallet::managed_account::managed_account_ref::ManagedAccountRefMut;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::Utxo;

use super::stored_coin::StoredParentState;
use crate::changeset::ClientWalletStartState;
use crate::wallet::asset_lock::tracked::TrackedAssetLock;

/// How long after the store first had it a send without an InstantSend lock is still replayed.
///
/// Dash Core drops a transaction from its mempool after this time by default (`-mempoolexpiry`,
/// 336 hours). Later only this wallet would still bring the payment back, and the user may have
/// paid in another way since.
const REPLAY_UNLOCKED_SENDS_FOR: Duration = Duration::from_secs(336 * 60 * 60);

/// The spender that a store links to a coin of the wallet, for a coin that an unconfirmed
/// transaction spends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredInputCoin {
    /// The coin.
    pub outpoint: OutPoint,
    /// The linked spender.
    pub spender: Txid,
    /// What the store's row of `spender` says.
    pub spender_state: StoredParentState,
}

/// Why a transaction is taken for one that can never confirm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CannotConfirm {
    /// The network never locked it, and the store has had it for longer than nodes keep one. This
    /// is no proof, unlike the other reasons: the wallet gives the send up.
    TooOld,
    /// The final transaction `by` spent `coin`, one of the inputs.
    CoinHeld { coin: OutPoint, by: Txid },
    /// An input is an output of `parent`, which can never confirm.
    BuiltOn { parent: Txid },
}

/// The transactions among `unconfirmed` that can never confirm: they are among `too_old`, a final
/// transaction has one of their coins, or they spend an output of such a transaction.
///
/// `coins` are the wallet's coins among the inputs, as the store has them. A transaction counts
/// as final when its row is InstantSend-locked or in a block, or when it funds one of
/// `asset_locks` that the network accepted: the row of such a transaction often stays in the
/// mempool state.
///
/// This only finds evidence against a transaction. An input without a row in `coins`, such as
/// one of another wallet, is none, so a host that hands over no coins gets an empty answer.
///
/// The winner that a sweep recorded on a coin is none either, and is not read on purpose. A store
/// marks every coin with it that did not come free, also one that the winner did not spend and
/// another unconfirmed transaction still claims: that transaction can confirm. A coin that such a
/// winner did spend without being its linked spender is missed. Replaying a dead send then is
/// the smaller harm.
fn transactions_that_cannot_confirm<'a>(
    unconfirmed: impl IntoIterator<Item = &'a Transaction>,
    too_old: impl IntoIterator<Item = Txid>,
    coins: &[StoredInputCoin],
    asset_locks: impl IntoIterator<Item = &'a TrackedAssetLock>,
) -> BTreeMap<Txid, CannotConfirm> {
    let accepted_locks: BTreeSet<Txid> = asset_locks
        .into_iter()
        .filter(|lock| lock.status.is_accepted_by_core())
        .map(|lock| lock.out_point.txid)
        .collect();
    let final_spenders: BTreeMap<OutPoint, Txid> = coins
        .iter()
        .filter(|coin| {
            coin.spender_state != StoredParentState::Unconfirmed
                || accepted_locks.contains(&coin.spender)
        })
        .map(|coin| (coin.outpoint, coin.spender))
        .collect();

    let mut lost: BTreeMap<Txid, CannotConfirm> = too_old
        .into_iter()
        .map(|txid| (txid, CannotConfirm::TooOld))
        .collect();
    let mut children: BTreeMap<Txid, Vec<Txid>> = BTreeMap::new();
    for transaction in unconfirmed {
        let txid = transaction.txid();
        for input in &transaction.input {
            let coin = input.previous_output;
            children.entry(coin.txid).or_default().push(txid);
            if let Some(by) = final_spenders.get(&coin).filter(|by| **by != txid) {
                lost.insert(txid, CannotConfirm::CoinHeld { coin, by: *by });
            }
        }
    }

    let mut parents: VecDeque<Txid> = lost.keys().copied().collect();
    while let Some(parent) = parents.pop_front() {
        for child in children.remove(&parent).unwrap_or_default() {
            lost.entry(child).or_insert_with(|| {
                parents.push_back(child);
                CannotConfirm::BuiltOn { parent }
            });
        }
    }
    lost
}

/// Whether a send without an InstantSend lock is given up at `now` because the store first had it at
/// `first_seen`, more than [`REPLAY_UNLOCKED_SENDS_FOR`] before. Both are Unix seconds. A send
/// without a time (`0`) counts as recent.
pub(crate) fn is_past_replay_limit(first_seen: u64, now: u64) -> bool {
    first_seen != 0 && now.saturating_sub(first_seen) > REPLAY_UNLOCKED_SENDS_FOR.as_secs()
}

/// Whether the store has had the unlocked `send` for too long ([`is_past_replay_limit`]).
///
/// Only a coin that is linked to the send shows that no lock was seen. Without one, or without a
/// time, the send counts as recent.
fn is_too_old(send: Txid, first_seen: Option<u64>, now: u64, coins: &[StoredInputCoin]) -> bool {
    first_seen.is_some_and(|first_seen| is_past_replay_limit(first_seen, now))
        && coins.iter().any(|coin| {
            coin.spender == send && coin.spender_state == StoredParentState::Unconfirmed
        })
}

/// Whether the network accepted the transaction that created `coin`, as the coin's own row says.
fn is_accepted(coin: &Utxo) -> bool {
    coin.is_confirmed || coin.is_instantlocked
}

/// What [`leave_out_transactions_that_cannot_confirm`] found and left out.
#[derive(Debug)]
pub struct LeftOut {
    /// Every transaction that can never confirm, a send to replay or not.
    pub cannot_confirm: BTreeMap<Txid, CannotConfirm>,
    /// How many of the sends to replay fund a tracked asset lock.
    pub asset_locks: usize,
    /// How many of the sends to replay were such a transaction, without those in `too_old`.
    pub sends: usize,
    /// How many of the sends to replay were given up for their age.
    pub too_old: usize,
    /// How many of the wallet's coins such a transaction created.
    pub coins: usize,
}

/// Take out of a wallet decoded from a store what its load must not replay, and the coins that a
/// transaction which can never confirm created. The store keeps its rows.
///
/// The funding transactions of the wallet's asset locks leave the list to replay, whatever the
/// status of the lock. The load applies their spends from the locks, except for a registration lock
/// that may never be sent, whose coins it only keeps out of coin selection. A replayed send is also
/// sent again, which is the asset-lock resume's decision. They are still read as evidence.
///
/// A send that can never confirm leaves the list because replaying it would hold its other coins
/// for good. The coins it created leave the wallet and its balances.
///
/// `related` are the wallet's unconfirmed transactions that are not to be replayed, and `coins`
/// the wallet's coins that these and the sends spend. Without `coins` no transaction is found that
/// can never confirm.
///
/// A send that the network never locked is given up in the same way once the store has had it for
/// [`REPLAY_UNLOCKED_SENDS_FOR`]: `first_seen` is when the store first had each send and `now` the
/// current time, both in Unix seconds. Its own coins stay in the wallet and can be spent.
///
/// A coin that the store has as confirmed or InstantSend-locked stays. Its row is ahead of the row
/// of its transaction then, and that transaction is not unconfirmed, so its age is no reason to
/// free the coins it spent.
pub fn leave_out_transactions_that_cannot_confirm(
    state: &mut ClientWalletStartState,
    related: &[Transaction],
    coins: &[StoredInputCoin],
    first_seen: &BTreeMap<Txid, u64>,
    now: u64,
) -> LeftOut {
    let accepted: BTreeSet<Txid> = state
        .wallet_info
        .utxos()
        .into_iter()
        .filter(|coin| is_accepted(coin))
        .map(|coin| coin.outpoint.txid)
        .collect();
    let funds_a_lock: BTreeSet<Txid> = state
        .unused_asset_locks
        .values()
        .flat_map(BTreeMap::keys)
        .map(|lock| lock.txid)
        .collect();
    let (lock_transactions, sends): (Vec<_>, Vec<_>) =
        std::mem::take(&mut state.unconfirmed_outgoing_txs)
            .into_iter()
            .partition(|send| funds_a_lock.contains(&send.txid()));
    state.unconfirmed_outgoing_txs = sends;
    let sends = &mut state.unconfirmed_outgoing_txs;
    let too_old = sends
        .iter()
        .map(Transaction::txid)
        .filter(|send| !accepted.contains(send))
        .filter(|send| is_too_old(*send, first_seen.get(send).copied(), now, coins));
    let cannot_confirm = transactions_that_cannot_confirm(
        sends.iter().chain(&lock_transactions).chain(related),
        too_old,
        coins,
        state.unused_asset_locks.values().flat_map(BTreeMap::values),
    );
    let offered = sends.len();
    sends.retain(|send| !cannot_confirm.contains_key(&send.txid()));
    let too_old = cannot_confirm
        .values()
        .filter(|reason| **reason == CannotConfirm::TooOld)
        .count();
    let mut left_out = LeftOut {
        sends: offered - sends.len() - too_old,
        too_old,
        coins: 0,
        asset_locks: lock_transactions.len(),
        cannot_confirm,
    };
    for account in state.wallet_info.accounts.all_accounts_mut() {
        if let ManagedAccountRefMut::Funds(account) = account {
            let held = account.utxos.len();
            account.utxos.retain(|outpoint, coin| {
                is_accepted(coin) || !left_out.cannot_confirm.contains_key(&outpoint.txid)
            });
            left_out.coins += held - account.utxos.len();
        }
    }
    if left_out.coins != 0 {
        state.wallet_info.update_balance();
    }
    left_out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wallet::asset_lock::tracked::AssetLockStatus;
    use dashcore::TxIn;
    use key_wallet::test_utils::TestWalletContext;
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

    fn txid(byte: u8) -> Txid {
        Txid::from_byte_array([byte; 32])
    }

    fn coin(byte: u8) -> OutPoint {
        OutPoint::new(txid(byte), 0)
    }

    fn spending(inputs: &[OutPoint]) -> Transaction {
        Transaction {
            version: 2,
            lock_time: 0,
            input: inputs
                .iter()
                .map(|previous_output| TxIn {
                    previous_output: *previous_output,
                    ..Default::default()
                })
                .collect(),
            output: Vec::new(),
            special_transaction_payload: None,
        }
    }

    fn linked(outpoint: OutPoint, spender: Txid, state: StoredParentState) -> StoredInputCoin {
        StoredInputCoin {
            outpoint,
            spender,
            spender_state: state,
        }
    }

    fn lock_funded_by(funding: Txid, status: AssetLockStatus) -> TrackedAssetLock {
        TrackedAssetLock {
            operation_id: None,
            out_point: OutPoint::new(funding, 0),
            transaction: spending(&[]),
            account_index: 0,
            funding_type: AssetLockFundingType::IdentityTopUp,
            identity_index: 0,
            amount: 1_000,
            status,
            proof: None,
            shielded_recipient: None,
            identity_recipient: None,
            minimum_recipient_credits: None,
            platform_address_recipients: None,
        }
    }

    fn start_state(lock: TrackedAssetLock, sends: Vec<Transaction>) -> ClientWalletStartState {
        let TestWalletContext {
            wallet,
            managed_wallet,
            ..
        } = TestWalletContext::new_random();
        ClientWalletStartState {
            wallet,
            wallet_info: managed_wallet,
            identity_manager: Default::default(),
            unused_asset_locks: BTreeMap::from([(0, BTreeMap::from([(lock.out_point, lock)]))]),
            unconfirmed_outgoing_txs: sends,
            dashpay_backfill: Default::default(),
            funding_issuance_floors: Default::default(),
        }
    }

    fn verdict(
        unconfirmed: &[&Transaction],
        coins: &[StoredInputCoin],
    ) -> BTreeMap<Txid, CannotConfirm> {
        transactions_that_cannot_confirm(unconfirmed.iter().copied(), [], coins, [])
    }

    #[test]
    fn should_find_a_send_that_lost_one_of_its_two_coins() {
        let send = spending(&[coin(1), coin(2)]);
        for state in [
            StoredParentState::InstantLocked,
            StoredParentState::InBlock { height: 101 },
        ] {
            let coins = [
                linked(coin(1), send.txid(), StoredParentState::Unconfirmed),
                linked(coin(2), txid(9), state),
            ];
            assert_eq!(
                verdict(&[&send], &coins),
                BTreeMap::from([(
                    send.txid(),
                    CannotConfirm::CoinHeld {
                        coin: coin(2),
                        by: txid(9)
                    }
                )])
            );
        }
    }

    /// `rival` and `send` both want coin 2, and only `rival` lost a coin to a final transaction.
    #[test]
    fn should_keep_a_send_that_shares_a_coin_with_a_lost_one() {
        let rival = spending(&[coin(1), coin(2)]);
        let send = spending(&[coin(2), coin(3)]);
        let coins = [
            linked(coin(1), txid(9), StoredParentState::InBlock { height: 101 }),
            linked(coin(2), send.txid(), StoredParentState::Unconfirmed),
            linked(coin(3), send.txid(), StoredParentState::Unconfirmed),
        ];
        let lost = verdict(&[&rival, &send], &coins);
        assert_eq!(lost.keys().collect::<Vec<_>>(), [&rival.txid()]);
    }

    #[test]
    fn should_keep_a_send_that_holds_its_own_coins() {
        let send = spending(&[coin(1), coin(2)]);
        let coins = [
            linked(coin(1), send.txid(), StoredParentState::InstantLocked),
            linked(coin(2), send.txid(), StoredParentState::Unconfirmed),
        ];
        assert_eq!(verdict(&[&send], &coins), BTreeMap::new());
    }

    #[test]
    fn should_keep_a_send_whose_rival_is_unconfirmed_too() {
        let send = spending(&[coin(1)]);
        let coins = [linked(coin(1), txid(9), StoredParentState::Unconfirmed)];
        assert_eq!(verdict(&[&send], &coins), BTreeMap::new());
    }

    #[test]
    fn should_count_a_rival_as_final_once_the_network_accepted_the_lock_it_funds() {
        let send = spending(&[coin(1)]);
        let coins = [linked(coin(1), txid(9), StoredParentState::Unconfirmed)];
        for (status, cannot_confirm) in [
            (AssetLockStatus::Built, false),
            (AssetLockStatus::Broadcast, false),
            (AssetLockStatus::InstantSendLocked, true),
            (AssetLockStatus::Consumed, true),
        ] {
            let lock = lock_funded_by(txid(9), status.clone());
            let lost = transactions_that_cannot_confirm([&send], [], &coins, [&lock]);
            assert_eq!(
                lost.contains_key(&send.txid()),
                cannot_confirm,
                "{status:?}"
            );
        }
    }

    /// The lost send itself need not be one the host offers: its coins may all be the winner's.
    #[test]
    fn should_find_every_send_built_on_the_change_of_a_lost_one() {
        let lost = spending(&[coin(1)]);
        let child = spending(&[coin(2), OutPoint::new(lost.txid(), 0)]);
        let grandchild = spending(&[OutPoint::new(child.txid(), 0)]);
        let unrelated = spending(&[coin(3)]);
        let coins = [linked(
            coin(1),
            txid(9),
            StoredParentState::InBlock { height: 101 },
        )];
        assert_eq!(
            // A child before its parent: the order must not matter.
            verdict(&[&grandchild, &unrelated, &child, &lost], &coins),
            BTreeMap::from([
                (
                    lost.txid(),
                    CannotConfirm::CoinHeld {
                        coin: coin(1),
                        by: txid(9)
                    }
                ),
                (
                    child.txid(),
                    CannotConfirm::BuiltOn {
                        parent: lost.txid()
                    }
                ),
                (
                    grandchild.txid(),
                    CannotConfirm::BuiltOn {
                        parent: child.txid()
                    }
                ),
            ])
        );
    }

    #[test]
    fn should_give_a_send_up_once_nodes_no_longer_keep_it() {
        const LIMIT: u64 = 14 * 24 * 60 * 60;
        let now = 1_800_000_000;
        let send = txid(9);
        let unlocked = [linked(coin(1), send, StoredParentState::Unconfirmed)];
        let locked = [linked(coin(1), send, StoredParentState::InstantLocked)];
        let anothers = [linked(coin(1), txid(8), StoredParentState::Unconfirmed)];
        for (case, first_seen, coins, too_old) in [
            ("past the limit", Some(now - LIMIT - 1), &unlocked[..], true),
            ("at the limit", Some(now - LIMIT), &unlocked, false),
            ("a clock set back", Some(now + LIMIT), &unlocked, false),
            ("no time", Some(0), &unlocked, false),
            ("no record", None, &unlocked, false),
            ("locked by the network", Some(1), &locked, false),
            ("linked to another send", Some(1), &anothers, false),
            ("a host without coin rows", Some(1), &[], false),
        ] {
            assert_eq!(is_too_old(send, first_seen, now, coins), too_old, "{case}");
        }
    }

    /// A final rival is proof, so it is the reason given also for an old send.
    #[test]
    fn should_give_up_what_is_built_on_a_send_that_is_too_old() {
        let old = spending(&[coin(1)]);
        let old_and_lost = spending(&[coin(2)]);
        let child = spending(&[OutPoint::new(old.txid(), 0)]);
        let coins = [linked(
            coin(2),
            txid(9),
            StoredParentState::InBlock { height: 101 },
        )];
        assert_eq!(
            transactions_that_cannot_confirm(
                [&old, &old_and_lost, &child],
                [old.txid(), old_and_lost.txid()],
                &coins,
                [],
            ),
            BTreeMap::from([
                (old.txid(), CannotConfirm::TooOld),
                (
                    old_and_lost.txid(),
                    CannotConfirm::CoinHeld {
                        coin: coin(2),
                        by: txid(9)
                    }
                ),
                (child.txid(), CannotConfirm::BuiltOn { parent: old.txid() }),
            ])
        );
    }

    /// Whatever the lock's status. The lock transaction is older than nodes keep one, and its age
    /// is no reason to give it up: the lock's resume decides about it.
    #[test]
    fn should_take_lock_transactions_off_the_replay_and_keep_what_is_built_on_them() {
        let lock_transaction = spending(&[coin(1)]);
        let child = spending(&[OutPoint::new(lock_transaction.txid(), 1)]);
        let other = spending(&[coin(2)]);
        let coins = [linked(
            coin(1),
            lock_transaction.txid(),
            StoredParentState::Unconfirmed,
        )];
        let first_seen = BTreeMap::from([(lock_transaction.txid(), 1)]);
        for status in [
            AssetLockStatus::Broadcast,
            AssetLockStatus::InstantSendLocked,
            AssetLockStatus::Consumed,
        ] {
            let lock = lock_funded_by(lock_transaction.txid(), status);
            let mut state = start_state(
                lock,
                vec![lock_transaction.clone(), child.clone(), other.clone()],
            );
            let left_out = leave_out_transactions_that_cannot_confirm(
                &mut state,
                &[],
                &coins,
                &first_seen,
                1_800_000_000,
            );
            assert_eq!(
                state.unconfirmed_outgoing_txs,
                [child.clone(), other.clone()]
            );
            assert_eq!(left_out.asset_locks, 1);
            assert_eq!(left_out.cannot_confirm, BTreeMap::new());
        }
    }

    #[test]
    fn should_leave_out_a_send_built_on_a_lock_transaction_that_lost_its_coin() {
        let lock_transaction = spending(&[coin(1)]);
        let child = spending(&[OutPoint::new(lock_transaction.txid(), 1)]);
        let coins = [linked(
            coin(1),
            txid(9),
            StoredParentState::InBlock { height: 101 },
        )];
        let lock = lock_funded_by(lock_transaction.txid(), AssetLockStatus::Broadcast);
        let mut state = start_state(lock, vec![lock_transaction, child]);
        let left_out = leave_out_transactions_that_cannot_confirm(
            &mut state,
            &[],
            &coins,
            &BTreeMap::new(),
            1_800_000_000,
        );
        assert_eq!(state.unconfirmed_outgoing_txs, []);
        assert_eq!((left_out.asset_locks, left_out.sends), (1, 1));
    }

    #[test]
    fn should_keep_a_send_with_an_input_the_store_has_no_row_for() {
        let send = spending(&[coin(1), coin(2)]);
        let coins = [linked(coin(1), send.txid(), StoredParentState::Unconfirmed)];
        assert_eq!(verdict(&[&send], &coins), BTreeMap::new());
        assert_eq!(verdict(&[&send], &[]), BTreeMap::new());
    }
}
