//! Which of a store's unconfirmed transactions can never confirm.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use dashcore::{OutPoint, Transaction, Txid};
use key_wallet::managed_account::managed_account_ref::ManagedAccountRefMut;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

use super::stored_coin::StoredParentState;
use crate::changeset::ClientWalletStartState;
use crate::wallet::asset_lock::tracked::TrackedAssetLock;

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

/// Why a transaction can never confirm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CannotConfirm {
    /// The final transaction `by` spent `coin`, one of the inputs.
    CoinHeld { coin: OutPoint, by: Txid },
    /// An input is an output of `parent`, which can never confirm.
    BuiltOn { parent: Txid },
}

/// The transactions among `unconfirmed` that can never confirm: a final transaction has one of
/// their coins, or they spend an output of such a transaction.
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

    let mut lost = BTreeMap::new();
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

/// What [`leave_out_transactions_that_cannot_confirm`] found and left out.
#[derive(Debug)]
pub struct LeftOut {
    /// Every transaction that can never confirm, a send to replay or not.
    pub cannot_confirm: BTreeMap<Txid, CannotConfirm>,
    /// How many of the sends to replay were such a transaction.
    pub sends: usize,
    /// How many of the wallet's coins such a transaction created.
    pub coins: usize,
}

/// Take the transactions that can never confirm out of a wallet decoded from a store: the sends out
/// of the list to replay, because replaying one would hold its other coins for good, and the coins
/// that such a transaction created out of the wallet and its balances. The store keeps its rows.
///
/// `related` are the wallet's unconfirmed transactions that are not to be replayed, and `coins`
/// the wallet's coins that these and the sends spend. Without `coins` nothing changes.
///
/// A coin that the store has as confirmed or InstantSend-locked stays. Its row is ahead of the row
/// of its transaction then, and that transaction is not unconfirmed.
pub fn leave_out_transactions_that_cannot_confirm(
    state: &mut ClientWalletStartState,
    related: &[Transaction],
    coins: &[StoredInputCoin],
) -> LeftOut {
    let sends = &mut state.unconfirmed_outgoing_txs;
    let cannot_confirm = transactions_that_cannot_confirm(
        sends.iter().chain(related),
        coins,
        state.unused_asset_locks.values().flat_map(BTreeMap::values),
    );
    let offered = sends.len();
    sends.retain(|send| !cannot_confirm.contains_key(&send.txid()));
    let mut left_out = LeftOut {
        sends: offered - sends.len(),
        coins: 0,
        cannot_confirm,
    };
    for account in state.wallet_info.accounts.all_accounts_mut() {
        if let ManagedAccountRefMut::Funds(account) = account {
            let held = account.utxos.len();
            account.utxos.retain(|outpoint, coin| {
                coin.is_confirmed
                    || coin.is_instantlocked
                    || !left_out.cannot_confirm.contains_key(&outpoint.txid)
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

    fn verdict(
        unconfirmed: &[&Transaction],
        coins: &[StoredInputCoin],
    ) -> BTreeMap<Txid, CannotConfirm> {
        transactions_that_cannot_confirm(unconfirmed.iter().copied(), coins, [])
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
            let lost = transactions_that_cannot_confirm([&send], &coins, [&lock]);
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
    fn should_keep_a_send_with_an_input_the_store_has_no_row_for() {
        let send = spending(&[coin(1), coin(2)]);
        let coins = [linked(coin(1), send.txid(), StoredParentState::Unconfirmed)];
        assert_eq!(verdict(&[&send], &coins), BTreeMap::new());
        assert_eq!(verdict(&[&send], &[]), BTreeMap::new());
    }
}
