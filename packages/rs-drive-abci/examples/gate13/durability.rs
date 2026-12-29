//! Finalize an already executed block, as in the ABCI finalization integration tests.
//! The fixture has no live validator quorum. Only its commit signature is synthetic.
use super::*;
use drive_abci::{
    abci::app::{FullAbciApplication, TransactionalApplication},
    execution::types::{
        block_execution_context::v0::BlockExecutionContextV0,
        block_state_info::v0::BlockStateInfoV0,
    },
    platform_types::platform::Platform as Node,
    platform_types::{epoch_info::v0::EpochInfoV0, platform_state::PlatformStateV0Methods},
    rpc::core::MockCoreRPCLike,
};
use rocksdb::{statistics::Ticker, Options, DB};
use std::{fs, path::Path};
use tenderdash_abci::{
    proto::{
        abci::{CommitInfo, RequestFinalizeBlock},
        google::protobuf::Timestamp,
        types::{Block, BlockId, Data, Header},
        version::Consensus,
    },
    Application,
};

fn finalize(app: &FullAbciApplication<MockCoreRPCLike>, r: &Request, root: [u8; 32]) -> Time {
    let p = app.platform;
    let state = p.state.load();
    let quorum: [u8; 32] = state.current_validator_set_quorum_hash().into();
    let hash = *blake3::hash(&root).as_bytes();
    let b = r.info;
    app.block_execution_context.write().unwrap().replace(
        BlockExecutionContextV0 {
            block_state_info: BlockStateInfoV0 {
                height: b.height,
                round: 0,
                block_time_ms: b.time_ms,
                previous_block_time_ms: Some(b.time_ms - 3000),
                proposer_pro_tx_hash: [0; 32],
                core_chain_locked_height: b.core_height,
                block_hash: Some(hash),
                app_hash: Some(root),
            }
            .into(),
            epoch_info: EpochInfoV0 {
                current_epoch_index: 0,
                previous_epoch_index: Some(0),
                is_epoch_change: false,
            }
            .into(),
            unsigned_withdrawal_transactions: Default::default(),
            block_address_balance_changes: Default::default(),
            block_platform_state: state.as_ref().clone(),
            proposer_results: None,
            consensus_params_record: None,
        }
        .into(),
    );
    let request = RequestFinalizeBlock {
        commit: Some(CommitInfo {
            quorum_hash: quorum.to_vec(),
            block_signature: vec![0; 96],
            ..Default::default()
        }),
        hash: hash.to_vec(),
        height: b.height as i64,
        block: Some(Block {
            witness_part_set_header: sidecar(&r.witnesses),
            header: Some(Header {
                version: Some(Consensus { block: 3, app: 16 }),
                chain_id: p.config.abci.chain_id.clone(),
                height: b.height as i64,
                time: Some(Timestamp {
                    seconds: (b.time_ms / 1000) as i64,
                    nanos: 0,
                }),
                last_commit_hash: vec![0; 32],
                data_hash: vec![0; 32],
                validators_hash: vec![0; 32],
                next_validators_hash: vec![0; 32],
                consensus_hash: vec![0; 32],
                next_consensus_hash: vec![0; 32],
                app_hash: root.to_vec(),
                results_hash: vec![0; 32],
                proposed_app_version: 16,
                proposer_pro_tx_hash: vec![0; 32],
                core_chain_locked_height: b.core_height,
                ..Default::default()
            }),
            data: Some(Data { txs: r.txs.clone() }),
            evidence: Some(Default::default()),
            ..Default::default()
        }),
        block_id: Some(BlockId {
            hash: hash.to_vec(),
            part_set_header: Some(PartSetHeader {
                total: 0,
                hash: vec![0; 32],
            }),
            state_id: vec![0; 32],
        }),
        ..Default::default()
    };
    let start = Time::now();
    app.finalize_block(request).unwrap();
    Time::now() - start
}

fn bytes(path: &Path, ext: &str) -> u64 {
    fs::read_dir(path)
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == ext))
        .map(|e| e.metadata().unwrap().len())
        .sum()
}

// GroveDB keeps its RocksDB handle private. Drain the closed disposable copy
// with the same locked RocksDB crate, never modifying the timed database.
fn drain(path: &Path) -> Value {
    let mut opts = Options::default();
    opts.enable_statistics();
    let names = DB::list_cf(&opts, path).unwrap();
    let db = DB::open_cf(&opts, path, &names).unwrap();
    let debt = || {
        names
            .iter()
            .map(|n| {
                db.property_int_value_cf(
                    db.cf_handle(n).unwrap(),
                    "rocksdb.estimate-pending-compaction-bytes",
                )
                .unwrap()
                .unwrap()
            })
            .sum::<u64>()
    };
    let before = debt();
    let start = Time::now();
    for name in &names {
        db.compact_range_cf(db.cf_handle(name).unwrap(), None::<&[u8]>, None::<&[u8]>);
    }
    json!({"elapsed":Time::now()-start,"debt_before":before,"debt_after":debt(),
        "read":opts.get_ticker_count(Ticker::CompactReadBytes),"write":opts.get_ticker_count(Ticker::CompactWriteBytes),
        "stall_us":opts.get_ticker_count(Ticker::StallMicros)})
}

pub(super) fn run(a: &Args, f: &Fixture, v: &PlatformVersion) {
    let reference = Request::new(
        a,
        f,
        if a.fail.is_some_and(|i| i > 0) {
            "R"
        } else {
            "A"
        },
    );
    // Also drain a sequence without a flush or reopen between commits. Partition
    // the valid prefix in order so each signature and nonce is used exactly once.
    let success = a.success.then(|| Request::new(a, f, "A"));
    let parts = reference.filler.min(8);
    for i in 0..a.durability + usize::from(parts > 1) {
        let sequence = i == a.durability;
        let r = if !sequence && i % 2 == 1 {
            success.as_ref().unwrap_or(&reference)
        } else {
            &reference
        };
        let count = if sequence { parts } else { 1 };
        let p = fixture::checkpoint(&f.p);
        let path = p.config.db_path.clone();
        let before = bytes(&path, "log");
        let mut blocks = Vec::new();
        let mut last = None;
        for height in 0..count {
            let mut part = r.clone();
            let start = height * r.filler / count;
            let end = if height + 1 == count {
                r.txs.len()
            } else {
                (height + 1) * r.filler / count
            };
            part.info.height += height as u64;
            part.info.time_ms += height as u64 * 3000;
            part.filler = end.min(r.filler) - start;
            part.start = r.start.min(end) - start;
            part.txs = r.txs[start..end].to_vec();
            if a.split {
                part.witnesses = r.witnesses[start..end].to_vec();
            }
            if height + 1 != count {
                part.targets.clear();
            }
            for g in &part.targets {
                fixture::admit(&p, &g.raw, v);
            }
            part.proposer = true;
            p.drive.cache.data_contracts.clear_block_cache();
            let baseline = {
                let tx = p.drive.grove.start_transaction();
                part.execute(&p, &tx, part.plan(a, false, None), v)
            };
            part.proposer = false;
            p.drive.cache.data_contracts.clear_block_cache();
            let app = FullAbciApplication::new(&p.platform);
            app.start_transaction();
            let sample = {
                let guard = app.transaction.read().unwrap();
                let tx = guard.as_ref().unwrap();
                let s = part.execute(&p, tx, part.plan(a, false, None), v);
                part.verify(a, &p, f.contract, tx, &s, v);
                assert_eq!(s.results, baseline.results);
                assert_eq!(s.end, baseline.end);
                s
            };
            let elapsed = finalize(&app, &part, sample.end);
            let commit = bench::take_commit();
            drop(app);
            assert_eq!(root(&p, &p.drive.grove.start_transaction()), sample.end);
            blocks.push(
                json!({"height":part.info.height,"root":hex::encode(sample.end),
                               "commit":commit,"finalize":elapsed}),
            );
            last = Some((part, sample));
        }
        let (part, sample) = last.unwrap();
        let wal = bytes(&path, "log").saturating_sub(before);
        let start = Time::now();
        for e in fs::read_dir(&path)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "log"))
        {
            fs::File::open(e.path()).unwrap().sync_all().unwrap();
        }
        let sync = Time::now() - start;
        let sst = bytes(&path, "sst");
        let start = Time::now();
        p.drive.grove.flush().unwrap();
        let flush = Time::now() - start;
        let flush_bytes = bytes(&path, "sst").saturating_sub(sst);
        let config = p.config.clone();
        drop(p.platform);
        let compaction = drain(&path);
        let reopened = Platform {
            platform: Node::<MockCoreRPCLike>::open(&path, Some(config), None).unwrap(),
            tempdir: p.tempdir,
        };
        let tx = reopened.drive.grove.start_transaction();
        assert_eq!(root(&reopened, &tx), sample.end);
        part.verify(a, &reopened, f.contract, &tx, &sample, v);
        println!(
            "{}",
            json!({"durability":i,"role":r.role,"blocks":blocks,"sequence":sequence,"sync":sync,"wal":wal,"flush":flush,"sst_growth":flush_bytes,
            "compaction":compaction,"rss":usage()[4],"root":hex::encode(sample.end),"verified":true})
        );
    }
}
