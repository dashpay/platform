//! Execute each split block on independent chains starting from the same seeded strategy.
mod transitions;

use crate::execution::run_chain_for_strategy;
use crate::strategy::{ChainExecutionOutcome, NetworkStrategy};
use crate::witness_blocks::{create, finalize, proposal, top_up, VERSION};
use dpp::block::extended_block_info::v0::ExtendedBlockInfoV0Getters;
use dpp::dashcore::hashes::Hash;
use dpp::dashcore::Txid;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::util::hash::hash_single;
use drive_abci::abci::app::FullAbciApplication;
use drive_abci::config::{PlatformConfig, PlatformTestConfig};
use drive_abci::execution::types::block_execution_context::v0::BlockExecutionContextV0MutableGetters;
use drive_abci::platform_types::platform_state::PlatformStateV0Methods;
use drive_abci::rpc::core::MockCoreRPCLike;
use drive_abci::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use prost::Message;
use tenderdash_abci::proto::abci::{
    response_process_proposal::ProposalStatus, response_verify_vote_extension::VerifyStatus,
    RequestExtendVote, RequestProcessProposal, RequestVerifyVoteExtension, ResponseExtendVote,
    ResponseFinalizeBlock, ResponseProcessProposal, ResponseVerifyVoteExtension,
};
use tenderdash_abci::proto::types::VoteExtension;
use tenderdash_abci::Application;

type App<'a> = FullAbciApplication<'a, MockCoreRPCLike>;

fn platform() -> TempPlatform<MockCoreRPCLike> {
    TestPlatformBuilder::new()
        .with_config(PlatformConfig {
            block_spacing_ms: 3000,
            testing_configs: PlatformTestConfig::default_minimal_verifications(),
            ..Default::default()
        })
        .with_initial_protocol_version(VERSION.protocol_version)
        .build_with_mock_rpc()
}

async fn start(p: &mut TempPlatform<MockCoreRPCLike>) -> ChainExecutionOutcome<'_> {
    p.core_rpc
        .expect_send_raw_transaction()
        .returning(|_| Ok(Txid::all_zeros()));
    let config = p.config.clone();
    run_chain_for_strategy(
        p,
        2,
        NetworkStrategy {
            total_hpmns: 50,
            validator_quorum_count: 10,
            chain_lock_quorum_count: 10,
            ..Default::default()
        },
        config,
        15,
        &mut None,
        &mut None,
    )
    .await
}

fn next_block(
    chain: &ChainExecutionOutcome,
    pairs: Vec<RawStateTransition>,
) -> RequestProcessProposal {
    let state = chain.abci_app.platform.state.load();
    let height = state.last_committed_block_height() + 1;
    assert!(state.split_form_active_at_height(height).unwrap());
    let time = state
        .last_committed_block_info()
        .as_ref()
        .unwrap()
        .basic_info()
        .time_ms
        + chain.abci_app.platform.config.block_spacing_ms;
    let mut r = proposal(height as i64, time, pairs);
    r.core_chain_locked_height = state.last_committed_core_height();
    r.proposer_pro_tx_hash = chain.proposers[0].pro_tx_hash().to_byte_array().to_vec();
    r.quorum_hash = chain.current_quorum().quorum_hash.to_byte_array().to_vec();
    r
}

fn omitted(r: &RequestProcessProposal) -> RequestProcessProposal {
    RequestProcessProposal {
        witnesses: vec![],
        witnesses_omitted: true,
        ..r.clone()
    }
}

fn change_header(r: &mut RequestProcessProposal) {
    r.witness_part_set_header.as_mut().unwrap().hash[0] ^= 1;
}

#[derive(Clone)]
struct Output {
    process: ResponseProcessProposal,
    extend: ResponseExtendVote,
    verify: ResponseVerifyVoteExtension,
    finalize: ResponseFinalizeBlock,
    root: [u8; 32],
}

impl Output {
    fn compare(&self, other: &Self) -> Result<(), &'static str> {
        if self.process.encode_to_vec() != other.process.encode_to_vec() {
            return Err("ProcessProposal");
        }
        if self.extend != other.extend {
            return Err("ExtendVote");
        }
        if self.verify != other.verify {
            return Err("VerifyVoteExtension");
        }
        if self.finalize != other.finalize {
            return Err("FinalizeBlock");
        }
        if self.root != other.root {
            return Err("committed GroveDB root");
        }
        Ok(())
    }
}

fn root(app: &App) -> [u8; 32] {
    app.platform
        .drive
        .grove
        .root_hash(None, &VERSION.drive.grove_version)
        .value
        .unwrap()
}

fn execute(app: &App, r: &RequestProcessProposal) -> Output {
    let process = app.process_proposal(r.clone()).unwrap();
    assert_eq!(
        process.status(),
        ProposalStatus::Accept,
        "height {}: {process:?}",
        r.height
    );
    assert_eq!(process.tx_results.len(), r.txs.len());
    for (index, result) in process.tx_results.iter().enumerate() {
        assert_eq!(
            result.code, 0,
            "height {}, tx {index}: {result:?}",
            r.height
        );
        assert!(result.gas_used > 0);
    }
    let extend = app
        .extend_vote(RequestExtendVote {
            height: r.height,
            round: r.round,
            hash: r.hash.clone(),
        })
        .unwrap();
    let verify = app
        .verify_vote_extension(RequestVerifyVoteExtension {
            height: r.height,
            round: r.round,
            hash: r.hash.clone(),
            validator_pro_tx_hash: r.proposer_pro_tx_hash.clone(),
            vote_extensions: extend.vote_extensions.clone(),
        })
        .unwrap();
    assert_eq!(verify.status(), VerifyStatus::Accept);
    let mut commit = finalize(
        &app.platform.config.abci.chain_id,
        r,
        process.app_hash.clone(),
    );
    commit.commit.as_mut().unwrap().threshold_vote_extensions = extend
        .vote_extensions
        .iter()
        .map(|ext| VoteExtension {
            r#type: ext.r#type,
            extension: ext.extension.clone(),
            sign_request_id: ext.sign_request_id.clone(),
            signature: vec![0; 96],
        })
        .collect();
    let finalize = app.finalize_block(commit).unwrap();
    let root = root(app);
    assert_eq!(process.app_hash, root);
    let state = app.platform.state.load();
    assert_eq!(state.last_committed_block_app_hash(), Some(root));
    assert_eq!(state.last_committed_block_height(), r.height as u64);
    Output {
        process,
        extend,
        verify,
        finalize,
        root,
    }
}

async fn compare_chain(blocks: Vec<Vec<RawStateTransition>>) -> Vec<usize> {
    let mut vote_counts = vec![];
    let mut platforms = [platform(), platform(), platform()];
    let [a, b, c] = &mut platforms;
    let full = start(a).await;
    let replay = start(b).await;
    let alternate = start(c).await;
    assert_eq!(root(&full.abci_app), root(&replay.abci_app));
    assert_eq!(root(&full.abci_app), root(&alternate.abci_app));
    for pairs in blocks {
        let r = next_block(&full, pairs);
        let expected = execute(&full.abci_app, &r);
        vote_counts.push(expected.extend.vote_extensions.len());
        let mut without = omitted(&r);
        let actual = execute(&replay.abci_app, &without);
        assert_eq!(expected.compare(&actual), Ok(()), "height {}", r.height);
        change_header(&mut without);
        let other = execute(&alternate.abci_app, &without);
        assert_eq!(
            expected.compare(&other),
            Ok(()),
            "alternate header at height {}",
            r.height
        );
    }
    vote_counts
}

#[tokio::test]
async fn should_compare_mixed_blocks_with_identity_address_and_document_operations() {
    let (owner, signer, creation) = create(11).await;
    let (recipient, second_signer, second_creation) = create(12).await;
    let [funding, spend] = transitions::address_pair().await;
    let [legacy, split] = transitions::transfers(&owner, &recipient, &signer).await;
    let [contract, note] = transitions::contract_and_note(&recipient, &second_signer).await;
    let withdrawal = transitions::withdrawal(&owner, &signer, 3).await;
    let top_up = top_up(&owner, 15);
    let update = transitions::update(owner, signer, 4).await;
    let vote_counts = compare_chain(vec![
        vec![creation, second_creation, funding],
        vec![legacy, split, contract, spend],
        vec![withdrawal, note, top_up],
        vec![update],
    ])
    .await;
    // The withdrawal queued in the third block must produce a real vote extension.
    assert_eq!(vote_counts, [0, 0, 0, 1]);
}

#[tokio::test]
async fn should_compare_a_shielded_bundle_in_a_mixed_block() {
    let (owner, signer, creation) = create(20).await;
    let (recipient, _, second_creation) = create(21).await;
    let [legacy, split] = transitions::transfers(&owner, &recipient, &signer).await;
    let shield = transitions::shield(&owner, &signer, 3).await;
    compare_chain(vec![
        vec![creation, second_creation],
        vec![legacy, split, shield],
    ])
    .await;
}

#[tokio::test]
async fn should_bind_cached_verdict_to_sidecar_and_recheck_supplied_witnesses() {
    let mut p = platform();
    let chain = start(&mut p).await;
    let app = &chain.abci_app;
    let (_, _, creation) = create(13).await;
    let r = next_block(&chain, vec![creation]);
    let mut replay = omitted(&r);
    let accepted = app.process_proposal(replay.clone()).unwrap();
    assert_eq!(accepted.status(), ProposalStatus::Accept);
    // Mark the cached result and prove it is reused for an exact repeat.
    let mark = |request: &RequestProcessProposal| {
        let marker = vec![9; 32];
        assert_ne!(accepted.app_hash, marker);
        app.block_execution_context
            .write()
            .unwrap()
            .as_mut()
            .unwrap()
            .proposer_results_mut()
            .unwrap()
            .response
            .app_hash = marker.clone();
        assert_eq!(
            app.process_proposal(request.clone()).unwrap().app_hash,
            marker
        );
    };
    mark(&replay);
    change_header(&mut replay);
    assert_eq!(app.process_proposal(replay.clone()).unwrap(), accepted);
    mark(&replay);
    let mut supplied = r.clone();
    change_header(&mut supplied);
    assert_eq!(app.process_proposal(supplied.clone()).unwrap(), accepted);
    mark(&supplied);
    assert_eq!(app.process_proposal(r.clone()).unwrap(), accepted);

    assert_eq!(app.process_proposal(omitted(&r)).unwrap(), accepted);
    let mut corrupt = r;
    corrupt.witnesses[0][10] ^= 1;
    assert_eq!(
        app.process_proposal(corrupt).unwrap().status(),
        ProposalStatus::Reject
    );
}

#[tokio::test]
async fn should_reject_a_committed_but_unauthorized_witness_after_omission() {
    let mut p = platform();
    let chain = start(&mut p).await;
    let app = &chain.abci_app;
    let (_, _, mut creation) = create(16).await;
    // Keep the envelope and part set consistent with the damaged signature.
    // Pair decoding succeeds, so rejection requires actual authorization.
    let witness = creation.witness.as_mut().unwrap();
    witness[10] ^= 1;
    creation.transaction[2..34].copy_from_slice(&hash_single(witness));
    creation.decode(None, VERSION).unwrap();
    let request = next_block(&chain, vec![creation]);
    let before = root(app);
    assert_eq!(
        app.process_proposal(omitted(&request)).unwrap().status(),
        ProposalStatus::Accept
    );
    assert_eq!(
        app.process_proposal(request).unwrap().status(),
        ProposalStatus::Reject
    );
    assert_eq!(root(app), before);
}

#[tokio::test]
async fn should_detect_an_injected_witness_dependency_in_each_output() {
    let mut a = platform();
    let mut b = platform();
    let full = start(&mut a).await;
    let replay = start(&mut b).await;
    let (_, _, creation) = create(14).await;
    let r = next_block(&full, vec![creation]);
    let without = omitted(&r);
    let expected = execute(&full.abci_app, &r);
    let actual = execute(&replay.abci_app, &without);
    assert_eq!(expected.compare(&actual), Ok(()));
    // Apply the same fault to both executions. Only the omitted path should change.
    let check = |field, mutate: fn(&mut Output)| {
        let inject = |request: &RequestProcessProposal, mut output: Output| {
            if request.witnesses_omitted {
                mutate(&mut output);
            }
            output
        };
        let full = inject(&r, expected.clone());
        let replay = inject(&without, actual.clone());
        assert_eq!(full.compare(&replay), Err(field));
    };
    check("ProcessProposal", |o| o.process.tx_results[0].gas_used += 1);
    check("ExtendVote", |o| {
        o.extend.vote_extensions.push(Default::default())
    });
    check("VerifyVoteExtension", |o| {
        o.verify.status = VerifyStatus::Reject.into()
    });
    check("FinalizeBlock", |o| o.finalize.retain_height += 1);
    check("committed GroveDB root", |o| o.root[0] ^= 1);
}
