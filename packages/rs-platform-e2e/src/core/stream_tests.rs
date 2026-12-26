use super::{
    asset_lock::AssetLockKind::*,
    lock_stream::*,
    tests::{key, lock},
};
use anyhow::Result;
use async_trait::async_trait;
use bip37_bloom_filter::{BloomFilter, BloomFilterData};
use dapi_grpc::core::v0::{
    transactions_with_proofs_request::FromBlock, transactions_with_proofs_response::Responses,
    TransactionsWithProofsResponse,
};
use dpp::{
    dashcore::{blockdata::constants::genesis_block, InstantLock, MerkleBlock, Network, Txid},
    prelude::AssetLockProof,
};
use futures::{stream, StreamExt};
use std::{
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::Duration,
};
use tokio::time::Instant as Time;

struct View {
    core: AtomicUsize,
    platform: AtomicUsize,
}

#[async_trait]
impl ChainView for View {
    async fn transaction_status(&self, _: &Txid) -> Result<Option<TxStatus>> {
        Ok(Some(TxStatus {
            height: 42,
            instant_locked: true,
            chain_locked: self.core.fetch_add(1, Relaxed) > 0,
        }))
    }

    async fn platform_core_chain_locked_height(&self) -> Result<u32> {
        Ok(if self.platform.fetch_add(1, Relaxed) == 0 {
            41
        } else {
            43
        })
    }
}

fn instant(txid: Txid) -> LockEvent {
    LockEvent::InstantLock(InstantLock {
        txid,
        ..Default::default()
    })
}

fn block(txid: Txid) -> LockEvent {
    let mut h = genesis_block(Network::Regtest).header;
    h.merkle_root = txid.to_raw_hash().into();
    LockEvent::MerkleBlock(MerkleBlock::from_header_txids_with_predicate(
        &h,
        &[txid],
        |_| true,
    ))
}

#[test]
fn should_subscribe_by_height_for_internal_hash_and_public_key() {
    let id = lock().txid();
    let pk = key(1).public_key();
    let req = subscription(&id, &pk, 55);
    assert_eq!(req.from_block, Some(FromBlock::FromBlockHeight(55)));
    assert_eq!(req.count, 0);
    assert!(req.send_transaction_hashes);
    let f = req.bloom_filter.unwrap();
    let expected: BloomFilterData = BloomFilter::builder_n_tweak(2, 0.001, f.n_tweak)
        .unwrap()
        .add_element(&id.to_byte_array())
        .add_element(&pk.to_bytes())
        .build()
        .into();
    assert_eq!(f.v_data, expected.v_data);
    assert_eq!(f.n_hash_funcs, expected.n_hash_funcs);
}

fn assert_send<T: Send>(_: &T) {}
#[tokio::test(start_paused = true)]
async fn should_wait_for_the_requested_kind_and_ignore_unrelated_events() {
    let tx = lock();
    let id = tx.txid();
    let other = Txid::from_byte_array([7; 32]);
    for (kind, first_block, want_chain) in [
        (Any, false, false),
        (Any, true, true),
        (Instant, true, false),
        (Instant, false, false),
        (Chain, false, true),
        (Chain, true, true),
    ] {
        let view = View {
            core: 0.into(),
            platform: 0.into(),
        };
        let mut events = vec![instant(other), block(other)];
        if first_block {
            events.extend([block(id), instant(id)])
        } else {
            events.extend([instant(id), block(id)])
        }
        let f = await_proof(
            stream::iter(events.into_iter().map(Ok)),
            &tx,
            kind,
            &view,
            LockLimits::new(10),
        );
        assert_send(&f);
        match f.await.unwrap() {
            AssetLockProof::Instant(p) => {
                assert!(!want_chain);
                assert_eq!(p.instant_lock.txid, id);
            }
            AssetLockProof::Chain(p) => {
                assert!(want_chain);
                assert_eq!(p.core_chain_locked_height, 42);
                assert_eq!(p.out_point.txid, id);
                assert!(view.platform.load(Relaxed) >= 2);
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn should_report_core_view_after_sixty_seconds_without_instant_lock() {
    let tx = lock();
    let start = Time::now();
    let events = stream::iter([Ok(block(tx.txid()))]).chain(stream::pending());
    let e = await_proof(
        events,
        &tx,
        Instant,
        &View {
            core: 0.into(),
            platform: 0.into(),
        },
        LockLimits::new(10),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        e.contains("instant_locked: true")
            && e.contains("Instant")
            && e.contains(&tx.txid().to_string()),
        "{e}"
    );
    assert_eq!(start.elapsed(), Duration::from_secs(60));
}

#[tokio::test]
async fn should_resubscribe_once_on_end_or_transport_failure() {
    for items in [vec![], vec![Err(anyhow::anyhow!("lost"))]] {
        let count = AtomicUsize::new(0);
        let events = resume_once(stream::iter(items), || async {
            count.fetch_add(1, Relaxed);
            Ok(stream::iter(vec![Ok(LockEvent::Other)]))
        });
        assert_eq!(events.collect::<Vec<_>>().await.len(), 1);
        assert_eq!(count.load(Relaxed), 1);
    }
}

#[test]
fn should_surface_malformed_merkle_blocks_as_errors() {
    let events = decode(Ok(TransactionsWithProofsResponse {
        responses: Some(Responses::RawMerkleBlock(vec![1, 2, 3])),
    }));
    assert!(matches!(events.as_slice(), [Err(_)]));
}
