use super::*;
use crate::{context::offline, runner::RunOptions};
use dapi_grpc::core::v0::{BlockHeaders, InstantSendLockMessages, RawTransactions};
use dpp::dashcore::{
    bloom::{BloomFilter as CoreBloom, BloomFlags},
    consensus::serialize,
    constants::genesis_block,
    transaction::special_transaction::coinbase::CoinbasePayload,
    Network, PrivateKey, Txid,
};
use futures::stream;
use serde_json::from_value;
use std::collections::VecDeque;
use tokio::time::timeout;

fn headers(batch: &[Header]) -> HeaderEvent {
    HeaderEvent::BlockHeaders(BlockHeaders {
        headers: batch.iter().map(serialize).collect(),
    })
}

#[test]
fn should_require_a_linked_successor_of_the_post_replay_tip() -> Result<()> {
    let mut h = genesis_block(Network::Regtest).header;
    let mut batch = Vec::new();
    for _ in 0..12 {
        batch.push(h);
        h.prev_blockhash = h.block_hash();
    }
    let mut replay = Replay::default();
    replay.push(headers(&batch[..11]))?;
    let tip = Chain {
        blocks_count: 110,
        best_block_hash: batch[10].block_hash().to_byte_array().to_vec(),
        ..Default::default()
    };
    assert_eq!(replay.successor(100, &tip)?, None);
    replay.push(headers(&batch[11..]))?;
    assert_eq!(replay.successor(100, &tip)?, Some(batch[11].block_hash()));
    let wrong_tip = Chain {
        best_block_hash: vec![0; 32],
        ..tip
    };
    assert!(replay.successor(100, &wrong_tip).is_err());
    assert!(replay.push(headers(&batch[..1])).is_err());
    let mut broken = Replay::default();
    assert!(broken.push(headers(&[batch[0], batch[2]])).is_err());

    Ok(())
}

#[test]
fn should_require_ten_headers_and_a_decodable_chain_lock() -> Result<()> {
    let mut replay = Replay::default();
    let mut h = genesis_block(Network::Regtest).header;
    for _ in 0..10 {
        replay.push(headers(&[h]))?;
        h.prev_blockhash = h.block_hash();
    }
    assert!(replay.historical().is_err());
    replay.push(HeaderEvent::ChainLock(vec![0]))?;
    replay.push(HeaderEvent::ChainLock(vec![1; 132]))?;
    assert!(replay.historical().is_err());
    replay.locks.clear();
    replay.push(HeaderEvent::ChainLock(vec![1; 132]))?;
    assert_eq!(
        replay.historical()?.block_hash,
        BlockHash::from_byte_array([1; 32])
    );
    replay.push(headers(&[h]))?;
    assert!(replay.historical().is_err());
    Ok(())
}

fn raw(tx: &Transaction) -> TxEvent {
    TxEvent::RawTransactions(RawTransactions {
        transactions: vec![serialize(tx)],
    })
}

fn lock(txid: Txid) -> TxEvent {
    TxEvent::InstantSendLockMessages(InstantSendLockMessages {
        messages: vec![serialize(&InstantLock {
            txid,
            ..Default::default()
        })],
    })
}

fn merkle(txid: Txid) -> TxEvent {
    let mut h = genesis_block(Network::Regtest).header;
    h.merkle_root = txid.to_raw_hash().into();
    TxEvent::RawMerkleBlock(serialize(&MerkleBlock::from_header_txids_with_predicate(
        &h,
        &[txid],
        |_| true,
    )))
}

async fn delivered(events: Vec<TxEvent>, tx: &Transaction, mode: Delivery) -> Result<PaymentProof> {
    receive_payment(
        stream::iter(events.into_iter().map(|event| {
            Ok(TransactionsWithProofsResponse {
                responses: Some(event),
            })
        })),
        tx,
        mode,
        Instant::now() + Duration::from_secs(5),
    )
    .await
}

#[tokio::test]
async fn should_require_the_payment_then_its_own_proof() -> Result<()> {
    let tx = &genesis_block(Network::Regtest).txdata[0];
    let id = tx.txid();
    let other = Txid::from_byte_array([77; 32]);
    assert_eq!(
        delivered(vec![raw(tx), lock(id)], tx, Delivery::Live).await?,
        PaymentProof::InstantSend
    );
    assert_eq!(
        delivered(vec![raw(tx), merkle(id)], tx, Delivery::Live).await?,
        PaymentProof::Merkle
    );
    let TxEvent::RawMerkleBlock(raw_block) = merkle(id) else {
        unreachable!()
    };
    let mined = deserialize::<MerkleBlock>(&raw_block)?.header.block_hash();
    delivered(vec![raw(tx), merkle(id)], tx, Delivery::Historical(mined)).await?;
    // A block other than the mined one proves nothing about the requested height.
    let elsewhere = BlockHash::from_byte_array([5; 32]);
    assert!(delivered(
        vec![raw(tx), merkle(id)],
        tx,
        Delivery::Historical(elsewhere)
    )
    .await
    .is_err());
    assert!(
        delivered(vec![raw(tx), lock(id)], tx, Delivery::Historical(mined))
            .await
            .is_err()
    );
    assert!(delivered(vec![lock(id), raw(tx)], tx, Delivery::Live)
        .await
        .is_err());
    assert!(delivered(
        vec![raw(tx), lock(other), merkle(other)],
        tx,
        Delivery::Live
    )
    .await
    .is_err());
    assert!(delivered(vec![merkle(id)], tx, Delivery::Historical(mined))
        .await
        .is_err());
    assert!(delivered(
        vec![raw(tx), TxEvent::RawMerkleBlock(vec![1]), lock(id)],
        tx,
        Delivery::Live
    )
    .await
    .is_err());
    Ok(())
}

#[test]
fn should_filter_on_the_recipient_hash_in_the_output_script() -> Result<()> {
    let key = PrivateKey::from_byte_array(&[3; 32], Network::Regtest)?;
    let address = Address::p2pkh(&key.public_key(), Network::Regtest);
    let f = payment_filter(&address)?;
    let filter =
        CoreBloom::from_bytes(f.v_data, f.n_hash_funcs, f.n_tweak, BloomFlags::None).unwrap();
    assert!(filter.contains(
        address
            .script_pubkey()
            .p2pkh_public_key_hash_bytes()
            .unwrap()
    ));
    Ok(())
}

#[test]
fn should_compare_every_valid_operator_at_the_snapshot() -> Result<()> {
    let entry = |n| MasternodeInfo {
        pro_tx_hash: ProTxHash::from_byte_array([n; 32]),
        operator_public_key: [n; 48],
        voting_key_hash: [0; 20],
    };
    let core = || {
        from_value::<Vec<CoreEntry>>(json!([
            {"proTxHash": "02".repeat(32), "state":{"pubKeyOperator":"02".repeat(48)}},
            {"proTxHash": "01".repeat(32), "state":{"pubKeyOperator":"01".repeat(48)}}
        ]))
        .unwrap()
    };
    compare_entries(vec![entry(1), entry(2)], core())?;
    assert!(compare_entries(vec![entry(1)], core()).is_err());
    assert!(compare_entries(vec![entry(1), entry(2), entry(2)], core()).is_err());
    let mut changed = entry(2);
    changed.operator_public_key[0] = 3;
    assert!(compare_entries(vec![entry(1), changed], core()).is_err());
    Ok(())
}

struct Script {
    tip: Chain,
    tips: VecDeque<Chain>,
    starts: Vec<u32>,
    streams: VecDeque<HeaderStream>,
    block: Block,
    failing_tips: usize,
}

impl HeaderSource for Script {
    async fn tip(&mut self) -> Result<Chain> {
        if self.failing_tips > 0 {
            self.failing_tips -= 1;
            anyhow::bail!("tip unavailable");
        }
        Ok(self.tips.pop_front().unwrap_or_else(|| self.tip.clone()))
    }

    async fn headers(&mut self, start: u32, count: u32) -> Result<HeaderStream, Status> {
        assert_eq!(count, 0);
        self.starts.push(start);
        Ok(self.streams.pop_front().expect("unexpected subscription"))
    }

    async fn block(&mut self, hash: BlockHash) -> Result<Block> {
        assert_eq!(hash, self.block.block_hash());
        Ok(self.block.clone())
    }
}

fn messages(events: Vec<Result<HeaderEvent, Status>>) -> HeaderStream {
    stream::iter(events.into_iter().map(|r| {
        r.map(|event| BlockHeadersWithChainLocksResponse {
            responses: Some(event),
        })
    }))
    .boxed()
}

fn chain_lock(hash: BlockHash) -> HeaderEvent {
    HeaderEvent::ChainLock(serialize(&ChainLock {
        block_height: 10,
        block_hash: hash,
        signature: [7; 96].into(),
    }))
}

fn script() -> (CaseContext, Script, Vec<Header>) {
    let case = cases()
        .into_iter()
        .find(|case| case.name.contains("after_the_historical_ones"))
        .unwrap();
    let ctx = CaseContext::new(offline(16), case, &RunOptions::default());
    let mut block = genesis_block(Network::Regtest);
    let mut history = Vec::new();
    for _ in 0..HISTORY {
        history.push(block.header);
        block.header.prev_blockhash = block.block_hash();
    }
    // Version 1 coinbase payload: version, height and masternode list root.
    let mut payload = vec![1, 0];
    payload.extend(11u32.to_le_bytes());
    payload.extend([0; 32]);
    block.txdata[0].special_transaction_payload = Some(TransactionPayload::CoinbasePayloadType(
        deserialize::<CoinbasePayload>(&payload).unwrap(),
    ));
    let tip = Chain {
        blocks_count: HISTORY,
        best_block_hash: block.header.prev_blockhash.to_byte_array().to_vec(),
        ..Default::default()
    };
    (
        ctx,
        Script {
            tip,
            tips: VecDeque::new(),
            starts: vec![],
            streams: VecDeque::new(),
            block,
            failing_tips: 0,
        },
        history,
    )
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

#[tokio::test]
async fn should_check_the_first_live_lock_in_either_delivery_order() {
    for lock_first in [false, true] {
        let (_, source, _) = script();
        let tip = source.block.header.prev_blockhash;
        let HeaderEvent::ChainLock(lock) = chain_lock(tip) else {
            unreachable!()
        };
        let block = serialize(&source.block);
        for (bytes, valid) in [
            (block.clone(), false),
            ([block, lock.clone()].concat(), false),
            (lock, true),
        ] {
            let (ctx, mut source, history) = script();
            let mut events = vec![
                Ok(chain_lock(tip)),
                Ok(headers(&history)),
                Ok(headers(&[source.block.header])),
                Ok(HeaderEvent::ChainLock(bytes)),
            ];
            if lock_first {
                events.swap(2, 3);
            }
            events.push(Ok(chain_lock(tip)));
            source.streams.push_back(messages(events));
            let result = follow(&ctx, &mut source, deadline()).await;
            assert_eq!(ctx.reached(), ["new header", "live chain lock"]);
            assert_eq!(result.is_ok(), valid, "{result:?}");
        }
    }
}

#[tokio::test]
async fn should_wait_for_the_header_named_by_a_live_lock() -> Result<()> {
    let (ctx, mut source, history) = script();
    let mut later = source.block.header;
    later.prev_blockhash = source.block.block_hash();
    let lock = ChainLock {
        block_height: 12,
        block_hash: later.block_hash(),
        signature: [7; 96].into(),
    };
    source.streams.push_back(messages(vec![
        Ok(headers(&history)),
        Ok(headers(&[source.block.header])),
        Ok(HeaderEvent::ChainLock(serialize(&lock))),
        Ok(headers(&[later])),
    ]));
    follow(&ctx, &mut source, deadline()).await
}

#[tokio::test(start_paused = true)]
async fn should_keep_a_live_lock_across_a_reset_until_its_header_arrives() -> Result<()> {
    let (ctx, mut source, history) = script();
    let mut later = source.block.header;
    later.prev_blockhash = source.block.block_hash();
    let lock = ChainLock {
        block_height: 12,
        block_hash: later.block_hash(),
        signature: [7; 96].into(),
    };
    source.tips = [
        source.tip.clone(),
        source.tip.clone(),
        Chain {
            blocks_count: 12,
            best_block_hash: later.block_hash().to_byte_array().to_vec(),
            ..Default::default()
        },
    ]
    .into();
    source.streams.push_back(messages(vec![
        Ok(headers(&history)),
        Ok(headers(&[source.block.header])),
        Ok(HeaderEvent::ChainLock(serialize(&lock))),
        Err(Status::unavailable("reset")),
    ]));
    source.streams.push_back(messages(vec![
        Ok(chain_lock(source.block.header.prev_blockhash)),
        Ok(headers(&[source.block.header, later])),
    ]));
    follow(&ctx, &mut source, deadline()).await?;
    assert_eq!(source.starts, [1, 11]);
    Ok(())
}

#[tokio::test]
async fn should_reject_a_lock_outside_the_streamed_chain() {
    let (ctx, mut source, history) = script();
    source.streams.push_back(messages(vec![
        Ok(headers(&history)),
        Ok(headers(&[source.block.header])),
        Ok(chain_lock(BlockHash::all_zeros())),
    ]));
    assert!(follow(&ctx, &mut source, deadline()).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn should_resume_at_the_last_header_without_counting_snapshot_locks() {
    for valid in [true, false] {
        let (ctx, mut source, history) = script();
        let tip = source.block.header.prev_blockhash;
        source.streams.push_back(messages(vec![
            Ok(headers(&history)),
            Err(Status::unavailable("idle")),
        ]));
        let mut events = vec![
            Ok(chain_lock(tip)),
            Ok(headers(&history[9..])),
            Ok(headers(&[source.block.header])),
        ];
        if valid {
            events.push(Ok(chain_lock(tip)));
        }
        source.streams.push_back(messages(events));
        let result = follow(&ctx, &mut source, deadline()).await;
        assert_eq!(source.starts, [1, 10]);
        assert_eq!(result.is_ok(), valid, "{result:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn should_wait_until_the_stream_node_knows_the_mined_height() -> Result<()> {
    let (_, mut source, _) = script();
    source.tips = [HISTORY - 2, HISTORY - 1]
        .map(|blocks_count| Chain {
            blocks_count,
            ..Default::default()
        })
        .into();
    let start = Instant::now();
    wait_for_tip(&mut source, HISTORY, deadline()).await?;
    assert!(start.elapsed() >= Duration::from_secs(2));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn should_report_progress_when_the_header_stream_goes_quiet() {
    let (ctx, mut source, history) = script();
    source.streams.push_back(
        messages(vec![
            Ok(headers(&history)),
            Ok(headers(&[source.block.header])),
        ])
        .chain(stream::pending())
        .boxed(),
    );
    let result = timeout(
        Duration::from_secs(12),
        follow(&ctx, &mut source, deadline()),
    )
    .await
    .unwrap();
    assert!(result.unwrap_err().to_string().contains("11 headers"));
    assert_eq!(ctx.reached().last(), Some(&"live chain lock"));
}

#[tokio::test(start_paused = true)]
async fn should_report_a_payment_seen_without_its_proof_on_timeout() {
    let tx = &genesis_block(Network::Regtest).txdata[0];
    let events = stream::iter([Ok(TransactionsWithProofsResponse {
        responses: Some(raw(tx)),
    })])
    .chain(stream::pending());
    let result = timeout(
        Duration::from_secs(12),
        receive_payment(events, tx, Delivery::Live, deadline()),
    )
    .await
    .unwrap();
    let error = result.unwrap_err().to_string();
    assert!(
        error.contains("transaction seen: true") && error.contains(&tx.txid().to_string()),
        "{error}"
    );
}

#[tokio::test(start_paused = true)]
async fn should_never_retry_bad_headers_or_rpc_refusals() {
    for last in [
        Err(Status::invalid_argument("bad start")),
        Ok(headers(&[genesis_block(Network::Testnet).header])),
        Ok(HeaderEvent::BlockHeaders(BlockHeaders {
            headers: vec![vec![0]],
        })),
    ] {
        let (ctx, mut source, history) = script();
        source
            .streams
            .push_back(messages(vec![Ok(headers(&history)), last]));
        assert!(follow(&ctx, &mut source, deadline()).await.is_err());
        assert_eq!(source.starts, [1]);
        assert_eq!(ctx.reached().last(), Some(&"new header"));
    }
}

#[tokio::test(start_paused = true)]
async fn should_reject_a_reconnect_on_a_different_chain() {
    let (ctx, mut source, history) = script();
    source.streams.push_back(messages(vec![
        Ok(headers(&history)),
        Err(Status::unavailable("idle")),
    ]));
    source.streams.push_back(messages(vec![
        Ok(headers(&[source.block.header])),
        Ok(chain_lock(source.block.block_hash())),
    ]));
    let error = follow(&ctx, &mut source, deadline()).await.unwrap_err();
    assert!(error.to_string().contains("resume"), "{error}");
    assert_eq!(source.starts, [1, 10]);
}

#[tokio::test(start_paused = true)]
async fn should_retry_a_failed_tip_read_while_waiting_for_the_mined_height() -> Result<()> {
    let (_, mut source, _) = script();
    source.failing_tips = 2;
    wait_for_tip(&mut source, HISTORY, deadline()).await
}

#[tokio::test]
async fn should_report_replay_progress_with_a_terminal_stream_error() {
    let (ctx, mut source, history) = script();
    source.streams.push_back(messages(vec![
        Ok(headers(&history)),
        Err(Status::invalid_argument("bad start")),
    ]));
    let error = follow(&ctx, &mut source, deadline()).await.unwrap_err();
    let error = format!("{error:#}");
    assert!(
        error.contains("after 10 headers") && error.contains("bad start"),
        "{error}"
    );
}
