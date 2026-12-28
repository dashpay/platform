//! Round-trip the actual Rust debug format through the JSON log stream and the replay runner.
use super::witness_blocks::{create, finalize, proposal, top_up, VERSION};
use super::{
    execute_request, LoadedRequest, LogRequestStream, ReplayArgs, ReplayChecks,
    RequestSequenceValidator,
};
use crate::abci::app::FullAbciApplication;
use crate::config::{PlatformConfig, PlatformTestConfig};
use crate::execution::types::block_execution_context::v0::BlockExecutionContextV0Getters;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::fast_forward_to_block::fast_forward_to_block;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use clap::Parser;
use dpp::bls::SecretKey;
use dpp::core_types::validator_set::{v0::ValidatorSetV0, ValidatorSet};
use dpp::dashcore::hashes::Hash;
use dpp::dashcore::{BlockHash, ChainLock};
use rand::{rngs::StdRng, SeedableRng};
use std::fs;
use std::io::Write;
use tempfile::{tempdir, NamedTempFile};
use tenderdash_abci::proto::abci::{
    request::Value, response_process_proposal::ProposalStatus, Request, RequestInitChain,
    RequestPrepareProposal, RequestProcessProposal,
};
use tenderdash_abci::proto::types::{BlockParams, ConsensusParams, PartSetHeader, VersionParams};
use tenderdash_abci::Application;

fn log(file: &mut NamedTempFile, value: Value) {
    let request = Request { value: Some(value) };
    let entry = serde_json::json!({
        "fields": {"message": "received ABCI request", "request": format!("{request:?}")}
    });
    writeln!(file, "{entry}").unwrap();
}

fn prepare(r: &RequestProcessProposal) -> RequestPrepareProposal {
    RequestPrepareProposal {
        txs: r.txs.clone(),
        witnesses: r.witnesses.clone(),
        max_tx_bytes: 1_000_000,
        max_witness_bytes: 1_048_576,
        height: r.height,
        time: r.time,
        core_chain_locked_height: r.core_chain_locked_height,
        proposer_pro_tx_hash: r.proposer_pro_tx_hash.clone(),
        quorum_hash: r.quorum_hash.clone(),
        proposed_app_version: r.proposed_app_version,
        version: r.version,
        last_block_seed: r.last_block_seed.clone(),
        ..Default::default()
    }
}

#[test]
fn should_round_trip_witness_requests_limits_and_seeds_from_debug_logs() {
    let mut file = NamedTempFile::new().unwrap();
    let init = RequestInitChain {
        chain_id: "private".into(),
        consensus_params: Some(ConsensusParams {
            block: Some(BlockParams {
                max_witness_bytes: 1_048_576,
                witness_retention: 100_000,
                ..Default::default()
            }),
            version: Some(VersionParams {
                consensus_version: 3,
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    let process = RequestProcessProposal {
        txs: vec![vec![9], vec![1, 2]],
        witnesses: vec![vec![], vec![0, 128, 255]],
        witness_part_set_header: Some(PartSetHeader {
            total: 1,
            hash: vec![17; 32],
        }),
        last_block_seed: vec![7; 96],
        ..Default::default()
    };
    let omitted = RequestProcessProposal {
        witnesses: vec![],
        witnesses_omitted: true,
        ..process.clone()
    };
    let requests = [
        Value::InitChain(init),
        Value::PrepareProposal(prepare(&process)),
        Value::FinalizeBlock(finalize("private", &process, vec![1; 32])),
        Value::ProcessProposal(process),
        Value::ProcessProposal(omitted),
    ];
    for request in &requests {
        log(&mut file, request.clone());
    }
    let mut stream = LogRequestStream::open(file.path()).unwrap();
    for expected in requests {
        let actual = match stream.next_item().unwrap().unwrap().request {
            LoadedRequest::InitChain(r) => Value::InitChain(r),
            LoadedRequest::Prepare(r) => Value::PrepareProposal(r),
            LoadedRequest::Process(r) => Value::ProcessProposal(r),
            LoadedRequest::Finalize(r) => Value::FinalizeBlock(r),
            other => panic!("unexpected request {other:?}"),
        };
        assert_eq!(actual, expected);
    }
    assert!(stream.next_item().unwrap().is_none());
}

fn platform() -> TempPlatform<MockCoreRPCLike> {
    let mut p = TestPlatformBuilder::new()
        .with_config(PlatformConfig {
            testing_configs: PlatformTestConfig::default_minimal_verifications(),
            ..Default::default()
        })
        .with_initial_protocol_version(VERSION.protocol_version)
        .build_with_mock_rpc()
        .set_genesis_state();
    p.core_rpc.expect_get_best_chain_lock().returning(|| {
        Ok(ChainLock {
            block_height: 1,
            block_hash: BlockHash::all_zeros(),
            signature: [0; 96].into(),
        })
    });
    let mut state = p.state.load().as_ref().clone();
    state.set_next_epoch_protocol_version(VERSION.protocol_version);
    let quorum_hash = state.current_validator_set_quorum_hash();
    state.validator_sets_mut().insert(
        quorum_hash,
        ValidatorSet::V0(ValidatorSetV0 {
            quorum_hash,
            quorum_index: None,
            core_height: 1,
            members: Default::default(),
            threshold_public_key: SecretKey::random(&mut StdRng::seed_from_u64(3)).public_key(),
        }),
    );
    p.state.store(state.into());
    p.drive.set_genesis_time(1_000_000);
    fast_forward_to_block(&p, 1_000_000, 1, 1, 0, true);
    fast_forward_to_block(&p, 1_003_000, 2, 1, 0, false);
    p
}

#[derive(Parser)]
struct ReplayCommand {
    #[command(flatten)]
    args: ReplayArgs,
}

fn replay(file: &NamedTempFile, flags: &[&str]) -> (Vec<([u8; 32], [u8; 32])>, String) {
    let args = ReplayCommand::parse_from(
        ["replay", "--log", file.path().to_str().unwrap()]
            .into_iter()
            .chain(flags.iter().copied()),
    )
    .args;
    let p = platform();
    let app = FullAbciApplication::new(&p);
    let mut stream = LogRequestStream::open(&args.log).unwrap();
    let mut validator = RequestSequenceValidator::new(args.log);
    let dir = tempdir().unwrap();
    let report = dir.path().join("report.jsonl");
    let mut checks = ReplayChecks::open(Some(&report), None, None).unwrap();
    let mut roots = vec![];
    while let Some(item) = stream.next_item().unwrap() {
        validator.observe(&item).unwrap();
        let prepared_witnesses = match &item.request {
            LoadedRequest::Prepare(r) => Some(r.witnesses.clone()),
            _ => None,
        };
        let expected_mode = match &item.request {
            LoadedRequest::Process(r) => Some(r.witnesses_omitted || args.omit_witnesses),
            _ => None,
        };
        if let Some(height) =
            execute_request(&app, item, args.omit_witnesses, None, &mut checks).unwrap()
        {
            let state = p.state.load();
            assert_eq!(state.last_committed_block_height(), height);
            let root = p
                .drive
                .grove
                .root_hash(None, &VERSION.drive.grove_version)
                .value
                .unwrap();
            let app_hash = state.last_committed_block_app_hash().unwrap();
            assert_eq!(root, app_hash);
            roots.push((app_hash, root));
        } else if let Some(witnesses) = prepared_witnesses {
            let context = app.block_execution_context.read().unwrap();
            let records = &context
                .as_ref()
                .unwrap()
                .proposer_results()
                .unwrap()
                .response
                .tx_records;
            assert!(records.iter().map(|r| &r.witness).eq(&witnesses));
        } else if let Some(omitted) = expected_mode {
            // FinalizeBlock can execute afresh. Check the actual accepted context too.
            let context = app.block_execution_context.read().unwrap();
            let results = context.as_ref().unwrap().proposer_results().unwrap();
            assert_eq!(results.witnesses_omitted, omitted);
        }
    }
    validator.finish().unwrap();
    (roots, fs::read_to_string(report).unwrap())
}

#[tokio::test]
async fn should_replay_split_blocks_with_and_without_witnesses() {
    let (owner, _, create) = create(31).await;
    let mut file = NamedTempFile::new().unwrap();
    let mut pruned = NamedTempFile::new().unwrap();
    let source = platform();
    let app = FullAbciApplication::new(&source);
    for r in [
        proposal(3, 1_006_000, vec![create]),
        proposal(4, 1_009_000, vec![top_up(&owner, 32)]),
    ] {
        let accepted = app.process_proposal(r.clone()).unwrap();
        assert_eq!(accepted.status(), ProposalStatus::Accept);
        assert_eq!(accepted.tx_results[0].code, 0);
        let commit = finalize(&source.config.abci.chain_id, &r, accepted.app_hash);
        app.finalize_block(commit.clone()).unwrap();
        let omitted = RequestProcessProposal {
            witnesses: vec![],
            witnesses_omitted: true,
            ..r.clone()
        };
        log(&mut pruned, Value::ProcessProposal(omitted));
        log(&mut pruned, Value::FinalizeBlock(commit.clone()));
        log(&mut file, Value::PrepareProposal(prepare(&r)));
        log(&mut file, Value::ProcessProposal(r));
        log(&mut file, Value::FinalizeBlock(commit));
    }
    let full = replay(&file, &[]);
    let (roots, report) = &full;
    assert_eq!(roots.len(), 2);
    assert_ne!(roots[0], roots[1]);
    assert_eq!(report.lines().count(), 2);
    assert!(!report.contains("null"), "{report}");
    assert_eq!(full, replay(&file, &["--omit-witnesses"]));
    assert_eq!(full, replay(&pruned, &[]));
    assert_eq!(full, replay(&pruned, &["--omit-witnesses"]));
}
