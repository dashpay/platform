use super::{asset_lock::build_asset_lock, funding::*, utxo::*};
use crate::{
    cases,
    context::HarnessError,
    runner::{declared_cost, Case, Fixture, Funding::*, RunOptions, Tier},
};
use anyhow::Result;
use async_trait::async_trait;
use dpp::dashcore::{
    consensus::{deserialize, serialize},
    ecdsa,
    sighash::SighashCache,
    transaction::TransactionPayload,
    Address, Network, OutPoint, PrivateKey, Transaction, Txid,
};
use std::{
    collections::HashSet,
    sync::{
        atomic::{AtomicUsize, Ordering::Relaxed},
        Mutex,
    },
};

pub(super) fn key(n: u8) -> PrivateKey {
    PrivateKey::from_byte_array(&[n; 32], Network::Regtest).unwrap()
}

fn coin(index: u32, value: u64) -> Utxo {
    Utxo {
        outpoint: OutPoint::new(Txid::from_byte_array([1; 32]), index),
        value,
        script_pubkey: Address::p2pkh(&key(1).public_key(), Network::Regtest).script_pubkey(),
        confirmations: 1,
    }
}

pub(super) fn lock() -> Transaction {
    build_asset_lock(&coin(0, 3000), &key(1), 1000, &key(2), Network::Regtest).unwrap()
}

#[test]
fn should_sign_exactly_one_slot_and_credit_only_the_one_time_key() {
    let tx = lock();
    let input = coin(0, 3000);
    assert_eq!(
        (
            tx.version,
            u16::from_le_bytes(serialize(&tx)[2..4].try_into().unwrap()),
            tx.input.len(),
            tx.output.len()
        ),
        (3, 8, 1, 1)
    );
    assert_eq!(tx.input[0].previous_output, input.outpoint);
    assert!(tx.output[0].script_pubkey.is_op_return());
    assert_eq!(input.value - tx.output[0].value, 2000);
    let Some(TransactionPayload::AssetLockPayloadType(ref p)) = tx.special_transaction_payload
    else {
        panic!()
    };
    assert_eq!(p.credit_outputs.len(), 1);
    assert_eq!(p.credit_outputs[0].value, 1000);
    assert_eq!(
        p.credit_outputs[0].script_pubkey,
        Address::p2pkh(&key(2).public_key(), Network::Regtest).script_pubkey()
    );
    let sig = tx.input[0].script_sig.as_bytes();
    let end = sig[0] as usize;
    assert_eq!(sig[end], 1);
    assert_eq!(sig[end + 1], 33);
    assert_eq!(&sig[end + 2..], key(1).public_key().to_bytes());
    let hash = SighashCache::new(&tx)
        .legacy_signature_hash(0, &input.script_pubkey, 1)
        .unwrap();
    let signature = ecdsa::Signature::from_slice(&sig[1..=end]).unwrap();
    key(1)
        .public_key()
        .inner
        .verify(&hash.to_byte_array(), signature.signature.into())
        .unwrap();
    assert_eq!(deserialize::<Transaction>(&serialize(&tx)).unwrap(), tx);
}

fn slots() -> Vec<Slot> {
    let cases = cases::all();
    let mut a = cases[0];
    a.funding = &[AssetLock(1000), Payment(1000), UnbroadcastAssetLock(1000)];
    a.fixtures = &[Fixture::SharedDocumentsContract];
    let b = Case {
        name: "second",
        funding: &[AssetLock(1000)],
        ..a
    };
    let slots = schedule(&[&a, &b]);
    assert_eq!((slots.len(), cost(&slots)), (5, 30_113_000));
    assert_eq!(declared_cost(&[a, b]), (5, 30_113_000));
    slots
}

#[test]
fn should_plan_exact_outputs_and_absorb_dust() {
    let slots = slots();
    let need = cost(&slots);
    assert_eq!(cost(&[]), 0);
    assert!(plan(&[], &[]).unwrap().inputs.is_empty());
    for (extra, change, fee) in [(0, 0, 100000), (9999, 0, 109999), (10000, 10000, 100000)] {
        let p = plan(&slots, &[coin(1, 1), coin(2, need + extra)]).unwrap();
        assert_eq!((p.inputs.len(), p.change, p.fee), (1, change, fee));
        assert_eq!(
            p.outputs.iter().map(|(_, v)| *v).collect::<Vec<_>>(),
            slots.iter().map(|s| slot_value(s.kind)).collect::<Vec<_>>()
        );
        let tx = p.transaction(&key(1), Network::Regtest).unwrap();
        assert_eq!(tx.output.len(), slots.len() + usize::from(change > 0));
        if change > 0 {
            assert_eq!(tx.output.last().unwrap().value, change);
            assert_eq!(
                tx.output.last().unwrap().script_pubkey,
                coin(0, 0).script_pubkey
            )
        }
    }
    assert!(matches!(
        plan(&slots, &[coin(0, need - 1)]),
        Err(FundingError::Short { have, need: n }) if have == need - 1 && n == need
    ));
    assert!(matches!(
        plan(&vec![slots[0]; 251], &[]),
        Err(FundingError::TooManySlots)
    ));
}

#[test]
fn should_bound_smoke_inputs() {
    let cases = cases::all();
    let slots = schedule(
        &cases
            .iter()
            .filter(|c| c.tier == Tier::Smoke)
            .collect::<Vec<_>>(),
    );
    assert_eq!((slots.len(), cost(&slots)), (11, 68_819_000));
    assert_eq!(
        plan(&slots, &[coin(0, 100_000_000)]).unwrap().inputs.len(),
        1
    );
    let mut coins: Vec<_> = (0..50).map(|i| coin(i, cost(&slots) / 50)).collect();
    assert_eq!(plan(&slots, &coins).unwrap().inputs.len(), 50);
    coins[0].value -= 1;
    coins.push(coin(50, 1));
    assert!(matches!(
        plan(&slots, &coins),
        Err(FundingError::TooFragmented)
    ));
}

#[test]
fn should_consume_slots_once_by_owner_kind_and_amount() {
    let slots = slots();
    let p = plan(&slots, &[coin(0, cost(&slots))]).unwrap();
    let pool = SlotPool::new(&p, &p.transaction(&key(1), Network::Regtest).unwrap());
    let owner = slots[0].owner;
    let a = pool.take(owner, AssetLock(1000)).unwrap();
    let b = pool
        .take(SlotOwner::Case("second"), AssetLock(1000))
        .unwrap();
    assert_ne!(a.outpoint, b.outpoint);
    for input in [a, b] {
        let tx = build_asset_lock(&input, &key(1), 1000, &key(2), Network::Regtest).unwrap();
        assert_eq!(tx.input.len(), 1);
        assert_eq!(tx.input[0].previous_output, input.outpoint);
    }
    pool.take(owner, UnbroadcastAssetLock(1000)).unwrap();
    let fixture = SlotOwner::Fixture(Fixture::SharedDocumentsContract);
    let kind = AssetLock(SHARED_CONTRACT_DUFFS);
    pool.take(fixture, kind).unwrap();
    let error = pool.take(fixture, kind).unwrap_err();
    assert!(error.to_string().contains("earlier setup attempt"));
    assert_eq!(pool.spent_duffs(), p.fee);
    for kind in [AssetLock(1000), Payment(1001), UnbroadcastAssetLock(1000)] {
        let e = pool.take(owner, kind).unwrap_err();
        assert!(e.to_string().contains(cases::all()[0].name) && e.to_string().contains("100"));
    }
}

#[tokio::test]
async fn should_exclude_pending_spends_and_immature_coinbase_on_rerun() {
    let mut coins = vec![coin(0, 1), coin(1, 1), coin(2, 1), coin(3, 1)];
    coins[0].confirmations = 0;
    coins[1].confirmations = 100;
    coins[2].confirmations = 101;
    coins[3].outpoint.txid = Txid::from_byte_array([2; 32]);
    let mut spent = HashSet::new();
    for expected in [vec![2, 3], vec![2]] {
        let result = mature(merge_confirmed(coins.clone(), &spent), |id| async move {
            Ok(Some(id == Txid::from_byte_array([1; 32])))
        })
        .await
        .unwrap();
        assert_eq!(
            result.iter().map(|c| c.outpoint.vout).collect::<Vec<_>>(),
            expected
        );
        spent.insert(coins[3].outpoint);
    }
}

#[tokio::test]
async fn should_leave_out_a_coin_the_node_does_not_know_yet() {
    let mut coins = vec![coin(0, 1), coin(1, 1)];
    coins[1].outpoint.txid = Txid::from_byte_array([2; 32]);
    let result = mature(coins, |id| async move {
        Ok((id == Txid::from_byte_array([1; 32])).then_some(false))
    })
    .await
    .unwrap();
    assert_eq!(
        result.iter().map(|c| c.outpoint.vout).collect::<Vec<_>>(),
        [0]
    );
}

#[test]
fn should_sign_every_input_of_a_fragmented_funding() {
    let slots = slots();
    let coins: Vec<_> = (0..3).map(|i| coin(i, cost(&slots) / 2)).collect();
    let funding = plan(&slots, &coins).unwrap();
    assert!(funding.inputs.len() > 1);
    let tx = funding.transaction(&key(1), Network::Regtest).unwrap();
    for (index, input) in funding.inputs.iter().enumerate() {
        let sig = tx.input[index].script_sig.as_bytes();
        let end = sig[0] as usize;
        assert_eq!(&sig[end + 2..], key(1).public_key().to_bytes());
        let hash = SighashCache::new(&tx)
            .legacy_signature_hash(index, &input.script_pubkey, 1)
            .unwrap();
        let signature = ecdsa::Signature::from_slice(&sig[1..=end]).unwrap();
        key(1)
            .public_key()
            .inner
            .verify(&hash.to_byte_array(), signature.signature.into())
            .unwrap();
    }
    assert_eq!(deserialize::<Transaction>(&serialize(&tx)).unwrap(), tx);
}

struct Fake {
    error: Mutex<Option<SendError>>,
    found: bool,
    sent: AtomicUsize,
    reads: AtomicUsize,
}

impl Fake {
    fn new(error: SendError, found: bool) -> Self {
        Self {
            error: Mutex::new(Some(error)),
            found,
            sent: 0.into(),
            reads: 0.into(),
        }
    }
}

#[async_trait]
impl Broadcast for Fake {
    async fn send(&self, _: &Transaction, _: &RunOptions) -> Result<(), SendError> {
        self.sent.fetch_add(1, Relaxed);
        Err(self
            .error
            .lock()
            .unwrap()
            .take()
            .expect("broadcast was retried"))
    }

    async fn known(&self, _: Txid) -> Result<bool> {
        self.reads.fetch_add(1, Relaxed);
        Ok(self.found)
    }
}

#[tokio::test(start_paused = true)]
async fn should_check_ambiguous_broadcast_without_resending() {
    for (refused, found) in [(true, true), (false, true), (false, false)] {
        let error = if refused {
            SendError::Refused("rejected".into())
        } else {
            SendError::Transport("offline".into())
        };
        let api = Fake::new(error, found);
        let slots = slots();
        let p = plan(&slots, &[coin(0, cost(&slots))]).unwrap();
        let pool = SlotPool::new(&p, &p.transaction(&key(1), Network::Regtest).unwrap());
        let slot = slots[0];
        pool.take(slot.owner, slot.kind).unwrap();
        let result = broadcast(&api, &lock(), &RunOptions::default()).await;
        if !refused && found {
            result.unwrap();
        } else {
            assert!(result.unwrap_err().is::<HarnessError>())
        }
        assert_eq!(api.sent.load(Relaxed), 1);
        assert_eq!(api.reads.load(Relaxed) == 0, refused);
        assert!(pool.take(slot.owner, slot.kind).is_err());
    }
}

#[tokio::test]
async fn should_only_suggest_a_single_runner_for_conflicting_inputs() {
    for (message, conflict) in [
        ("fee too low", false),
        ("transaction rejected: bad-txns-inputs-missingorspent", true),
        ("txn-mempool-conflict", true),
    ] {
        let api = Fake::new(SendError::Refused(message.into()), false);
        let error = broadcast(&api, &lock(), &RunOptions::default())
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains(message));
        assert_eq!(error.contains("one runner"), conflict);
        assert_eq!(api.reads.load(Relaxed), 0);
    }
}

#[tokio::test]
async fn should_propagate_cancellation_during_broadcast_preparation() {
    let cancelled = RunOptions::default();
    cancelled.cancel.cancel();
    let cause = cancelled.permit_broadcast().unwrap_err();
    let message = cause.to_string();
    let api = Fake::new(SendError::Cancelled(cause), false);
    let error = broadcast(&api, &lock(), &RunOptions::default())
        .await
        .unwrap_err();
    assert!(error.is::<HarnessError>());
    assert_eq!(error.to_string(), message);
    assert_eq!(api.reads.load(Relaxed), 0);
}

#[tokio::test]
async fn should_require_a_broadcast_reply_even_if_the_payment_is_found() {
    let api = Fake::new(SendError::Transport("lost reply".into()), true);
    let accepted = broadcast(&api, &lock(), &RunOptions::default())
        .await
        .unwrap();
    assert!(!accepted.require_reply().unwrap_err().is::<HarnessError>());
    assert_eq!(api.sent.load(Relaxed), 1);
    assert_eq!(api.reads.load(Relaxed), 1);
}

#[tokio::test]
async fn should_skip_recent_outputs_absent_from_a_lagging_node_but_propagate_errors() {
    let recent = coin(0, 1000);
    let mut old = coin(1, 2000);
    old.confirmations = 101;
    old.outpoint.txid = Txid::from_byte_array([3; 32]);
    let coins = mature(vec![recent.clone(), old.clone()], |_| async { Ok(None) })
        .await
        .unwrap();
    assert_eq!(coins.len(), 1);
    assert_eq!(coins[0].outpoint, old.outpoint);
    let err = mature(vec![recent], |_| async {
        anyhow::bail!("transport failed")
    })
    .await
    .unwrap_err();
    assert_eq!(err.to_string(), "transport failed");
}
