//! Which of a store's unconfirmed transactions can never confirm.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use dashcore::{OutPoint, Transaction, Txid};

use super::stored_coin::StoredParentState;
use crate::wallet::asset_lock::tracked::TrackedAssetLock;

/// What a store records about a coin of the wallet that an unconfirmed transaction spends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredInputCoin {
    /// The coin.
    pub outpoint: OutPoint,
    /// The transaction the store links as the coin's spender, and what the row of that
    /// transaction says.
    pub spender: Option<(Txid, StoredParentState)>,
    /// The transaction that took the coin when the wallet dropped another spender of it.
    pub superseded_by: Option<Txid>,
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
pub fn transactions_that_cannot_confirm<'a>(
    unconfirmed: impl IntoIterator<Item = &'a Transaction>,
    coins: &[StoredInputCoin],
    asset_locks: impl IntoIterator<Item = &'a TrackedAssetLock>,
) -> BTreeMap<Txid, CannotConfirm> {
    let accepted_locks: BTreeSet<Txid> = asset_locks
        .into_iter()
        .filter(|lock| lock.status.is_accepted_by_core())
        .map(|lock| lock.out_point.txid)
        .collect();
    let holders: BTreeMap<OutPoint, Vec<Txid>> = coins
        .iter()
        .map(|coin| {
            let final_spender = coin.spender.and_then(|(txid, state)| {
                (state != StoredParentState::Unconfirmed || accepted_locks.contains(&txid))
                    .then_some(txid)
            });
            let holders = coin.superseded_by.into_iter().chain(final_spender);
            (coin.outpoint, holders.collect())
        })
        .collect();

    let mut lost = BTreeMap::new();
    let mut children: BTreeMap<Txid, Vec<Txid>> = BTreeMap::new();
    for transaction in unconfirmed {
        let txid = transaction.txid();
        for input in &transaction.input {
            let coin = input.previous_output;
            children.entry(coin.txid).or_default().push(txid);
            let rival = holders
                .get(&coin)
                .and_then(|holders| holders.iter().find(|holder| **holder != txid));
            if let Some(by) = rival {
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
            spender: Some((spender, state)),
            superseded_by: None,
        }
    }

    fn stamped(outpoint: OutPoint, winner: Txid) -> StoredInputCoin {
        StoredInputCoin {
            outpoint,
            spender: None,
            superseded_by: Some(winner),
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

    #[test]
    fn should_find_a_send_whose_coin_a_dropped_rivals_winner_took() {
        let send = spending(&[coin(1)]);
        assert_eq!(
            verdict(&[&send], &[stamped(coin(1), txid(9))]),
            BTreeMap::from([(
                send.txid(),
                CannotConfirm::CoinHeld {
                    coin: coin(1),
                    by: txid(9)
                }
            )])
        );
    }

    #[test]
    fn should_find_the_winner_of_a_coin_the_send_itself_is_linked_to() {
        let send = spending(&[coin(1)]);
        let coins = [StoredInputCoin {
            superseded_by: Some(txid(9)),
            ..linked(coin(1), send.txid(), StoredParentState::InstantLocked)
        }];
        assert!(verdict(&[&send], &coins).contains_key(&send.txid()));
    }

    #[test]
    fn should_keep_a_send_that_holds_its_own_coins() {
        let send = spending(&[coin(1), coin(2)]);
        let coins = [
            linked(coin(1), send.txid(), StoredParentState::InstantLocked),
            stamped(coin(2), send.txid()),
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
