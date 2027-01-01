//! Exercise the ABCI handlers with the same signed pairs as the authorization tests.
use super::*;
use crate::abci::app::FullAbciApplication;
use crate::execution::types::block_execution_context::v0::BlockExecutionContextV0MutableGetters;
use crate::execution::validation::state_transition::processor::v1::address_witness_and_proof_tests::{
    transfer as address_transfer, Addresses,
};
use crate::execution::validation::state_transition::test_helpers::{
    test_orchard_recipient, TestOrchardProver,
};
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::test::helpers::fast_forward_to_block::fast_forward_to_block;
use dpp::block::epoch::Epoch;
use dpp::bls::SecretKey;
use dpp::core_types::validator_set::{v0::ValidatorSetV0, ValidatorSet};
use dpp::dashcore::hashes::Hash;
use dpp::dashcore::{BlockHash, ChainLock};
use dpp::identity::accessors::IdentitySettersV0;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::identity_update_transition::methods::IdentityUpdateTransitionMethodsV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::shielded::builder::build_split_shield_from_identity_transition;
use dpp::state_transition::split_form::sign::AddressInput;
use dpp::util::hash::hash_single;
use dpp::version::mocks::v7_test::TEST_PLATFORM_V7;
use drive::drive::credit_pools::epochs::operations_factory::EpochOperations;
use drive::util::batch::grovedb_op_batch::GroveDbOpBatchV0Methods;
use drive::util::batch::GroveDbOpBatch;
use prost::Message;
use std::collections::BTreeMap;
use tenderdash_abci::merkle::merkle_hash;
use tenderdash_abci::proto::abci::{
    response_process_proposal::ProposalStatus, tx_record::TxAction, CommitInfo,
    RequestFinalizeBlock, RequestPrepareProposal, RequestProcessProposal,
};
use tenderdash_abci::proto::google::protobuf::Timestamp;
use tenderdash_abci::proto::types::{
    Block, BlockId, BlockParams, ConsensusParams, Data, EvidenceList, Header, PartSetHeader,
    WitnessData,
};
use tenderdash_abci::proto::version::Consensus;
use tenderdash_abci::Application;

pub(in crate::execution::validation::state_transition) fn ready(
    p: &mut Platform,
    version: &PlatformVersion,
) {
    p.config.testing_configs.block_commit_signature_verification = false;
    p.core_rpc.expect_get_best_chain_lock().returning(|| {
        Ok(ChainLock {
            block_height: 1,
            block_hash: BlockHash::all_zeros(),
            signature: [0; 96].into(),
        })
    });
    let mut state = state_at(p, version.protocol_version);
    state.set_next_epoch_protocol_version(version.protocol_version);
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
    fast_forward_to_block(p, 1_000_000, 1, 1, 0, true);
    // Publish the root after initializing the epoch.
    fast_forward_to_block(p, 1_003_000, 2, 1, 0, false);
}

fn process(pairs: &[RawStateTransition]) -> RequestProcessProposal {
    process_at(pairs, VERSION)
}

pub(in crate::execution::validation::state_transition) fn process_at(
    pairs: &[RawStateTransition],
    version: &PlatformVersion,
) -> RequestProcessProposal {
    let sidecar = pairs
        .iter()
        .any(|raw| raw.witness.as_ref().is_some_and(|w| !w.is_empty()));
    let witnesses: Vec<Vec<u8>> = if sidecar {
        pairs
            .iter()
            .map(|raw| raw.witness.clone().unwrap_or_default())
            .collect()
    } else {
        vec![]
    };
    let encoded = WitnessData {
        witnesses: witnesses.clone(),
    }
    .encode_to_vec();
    RequestProcessProposal {
        txs: pairs.iter().map(|raw| raw.transaction.clone()).collect(),
        witnesses,
        witness_part_set_header: sidecar.then(|| PartSetHeader {
            total: 1,
            hash: merkle_hash(&[encoded]).to_vec(),
        }),
        height: 3,
        time: Some(Timestamp {
            seconds: 1006,
            nanos: 0,
        }),
        hash: vec![8; 32],
        core_chain_locked_height: 1,
        proposer_pro_tx_hash: vec![0; 32],
        quorum_hash: vec![0; 32],
        proposed_app_version: version.protocol_version.into(),
        version: Some(Consensus {
            block: 0,
            app: version.protocol_version.into(),
        }),
        ..Default::default()
    }
}

pub(in crate::execution::validation::state_transition) fn prepare(
    r: &RequestProcessProposal,
    max_witness_bytes: i64,
) -> RequestPrepareProposal {
    RequestPrepareProposal {
        txs: r.txs.clone(),
        witnesses: r.witnesses.clone(),
        max_witness_bytes,
        max_tx_bytes: 1_000_000,
        height: r.height,
        time: r.time,
        core_chain_locked_height: r.core_chain_locked_height,
        proposer_pro_tx_hash: r.proposer_pro_tx_hash.clone(),
        quorum_hash: r.quorum_hash.clone(),
        proposed_app_version: r.proposed_app_version,
        version: Some(Consensus::default()),
        ..Default::default()
    }
}

fn omitted(mut r: RequestProcessProposal) -> RequestProcessProposal {
    r.witnesses.clear();
    r.witnesses_omitted = true;
    r
}

pub(in crate::execution::validation::state_transition) fn finalize(
    p: &Platform,
    r: &RequestProcessProposal,
    app_hash: Vec<u8>,
) -> RequestFinalizeBlock {
    RequestFinalizeBlock {
        height: r.height,
        hash: r.hash.clone(),
        commit: Some(CommitInfo {
            quorum_hash: r.quorum_hash.clone(),
            block_signature: vec![0; 96],
            ..Default::default()
        }),
        block: Some(Block {
            witness_part_set_header: r.witness_part_set_header.clone(),
            header: Some(Header {
                version: r.version,
                height: r.height,
                time: r.time,
                chain_id: p.config.abci.chain_id.clone(),
                last_commit_hash: vec![0; 32],
                data_hash: vec![0; 32],
                validators_hash: vec![0; 32],
                next_validators_hash: vec![0; 32],
                consensus_hash: vec![0; 32],
                next_consensus_hash: vec![0; 32],
                results_hash: vec![0; 32],
                app_hash,
                proposed_app_version: r.proposed_app_version,
                proposer_pro_tx_hash: r.proposer_pro_tx_hash.clone(),
                core_chain_locked_height: r.core_chain_locked_height,
                ..Default::default()
            }),
            data: Some(Data { txs: r.txs.clone() }),
            evidence: Some(EvidenceList::default()),
            ..Default::default()
        }),
        block_id: Some(BlockId {
            hash: r.hash.clone(),
            part_set_header: Some(PartSetHeader {
                total: 1,
                hash: vec![0; 32],
            }),
            state_id: vec![0; 32],
        }),
        ..Default::default()
    }
}

async fn transfers(p: &mut Platform) -> [RawStateTransition; 3] {
    let owner = sender(p, 45, dash_to_credits!(5.0));
    let recipient = sender(p, 60, dash_to_credits!(1.0));
    let key = &owner.transfer_key;
    let make = |nonce| {
        transfer(
            owner.identity.id(),
            recipient.identity.id(),
            1_000_000,
            nonce,
            key.id(),
            &owner.signer,
            key,
        )
    };
    let legacy = RawStateTransition {
        transaction: make(1).await.serialize_to_bytes().unwrap(),
        witness: None,
    };
    let split = async |nonce| {
        RawStateTransition::split(
            &sign(make(nonce).await, &owner.signer, key).await,
            Some(key.key_type()),
            VERSION,
        )
        .unwrap()
    };
    [legacy, split(2).await, split(3).await]
}

#[tokio::test]
async fn should_prepare_proposal_with_only_the_pairs_fitting_the_encoded_sidecar() {
    let mut p = platform();
    let pairs = transfers(&mut p).await;
    ready(&mut p, VERSION);
    let app = FullAbciApplication::new(&p.platform);
    let r = process(&pairs);
    let exact = 2 + 2 + r.witnesses[1].len() as i64;
    let mut limited = prepare(&r, i64::MAX);
    limited.max_tx_bytes = r.txs[0].len() as i64;
    let records = app.prepare_proposal(limited).unwrap().tx_records;
    assert_eq!(records[0].action(), TxAction::Unmodified);
    assert!(records[1..]
        .iter()
        .all(|record| record.action() == TxAction::Delayed && record.witness.is_empty()));
    for (budget, kept) in [(0, 1), (exact - 1, 1), (exact, 2), (2 * exact - 2, 3)] {
        let result = app.prepare_proposal(prepare(&r, budget)).unwrap();
        assert_eq!(result.tx_records.len(), 3);
        for (i, record) in result.tx_records.iter().enumerate() {
            assert_eq!(
                record.action(),
                if i < kept {
                    TxAction::Unmodified
                } else {
                    TxAction::Delayed
                }
            );
            assert_eq!(
                record.witness,
                if i < kept {
                    r.witnesses[i].clone()
                } else {
                    vec![]
                }
            );
        }
        assert_eq!(result.tx_results.len(), kept);
    }
}

#[tokio::test]
async fn should_remove_in_prepare_proposal_and_reject_in_process_proposal_on_invalid_authorization()
{
    let mut p = platform();
    let pairs = transfers(&mut p).await;
    ready(&mut p, VERSION);
    let app = FullAbciApplication::new(&p.platform);
    let good = process(&pairs[..2]);
    let mut invalid = good.clone();
    invalid.witnesses[1][10] ^= 1;
    invalid.txs[1][2..34].copy_from_slice(&hash_single(&invalid.witnesses[1]));
    let result = app.prepare_proposal(prepare(&invalid, 1000)).unwrap();
    assert_eq!(result.tx_records[1].action(), TxAction::Removed);
    assert!(result.tx_records[1].witness.is_empty());
    assert_eq!(result.tx_results.len(), 1);
    assert_eq!(
        app.process_proposal(invalid.clone()).unwrap().status(),
        ProposalStatus::Reject
    );
    assert!(app.block_execution_context.read().unwrap().is_none());
    assert!(app.transaction.read().unwrap().is_none());
    // The commitment matches. Only the signature is bad, so replay trusts the prior verdict.
    assert_eq!(
        app.process_proposal(omitted(invalid.clone()))
            .unwrap()
            .status(),
        ProposalStatus::Accept
    );
    assert_eq!(
        app.process_proposal(invalid).unwrap().status(),
        ProposalStatus::Reject
    );
    for case in 0..6 {
        let mut candidate = good.clone();
        let index = match case {
            0 => {
                candidate.witnesses[0].push(1);
                0
            }
            1 => {
                candidate.witnesses[1].clear();
                1
            }
            2 => {
                candidate.txs[1].truncate(33);
                1
            }
            3 => {
                candidate.txs[1][1] ^= 1;
                1
            }
            4 => {
                candidate.witnesses[1][0] ^= 1;
                1
            }
            _ => {
                candidate.witnesses[1].resize(100_000, 0);
                candidate.txs[1][2..34].copy_from_slice(&hash_single(&candidate.witnesses[1]));
                1
            }
        };
        let prepared = app.prepare_proposal(prepare(&candidate, 0)).unwrap();
        assert_eq!(
            prepared.tx_records[index].action(),
            TxAction::Removed,
            "{case}"
        );
        assert!(prepared.tx_records[index].witness.is_empty());
    }
    let valid = app.process_proposal(good.clone()).unwrap();
    assert_eq!(valid.status(), ProposalStatus::Accept);
    for case in 0..11 {
        let mut bad = good.clone();
        match case {
            0 => bad.witnesses[1][5] ^= 1,
            1 => bad.witnesses[1].clear(),
            2 => bad.witnesses[0].push(1),
            3 => bad.witnesses_omitted = true,
            4 => bad.witness_part_set_header = None,
            5 => bad.witness_part_set_header.as_mut().unwrap().total = 0,
            6 => bad.witness_part_set_header.as_mut().unwrap().hash.clear(),
            7 => bad.witnesses.clear(),
            8 => bad.txs[1][1] ^= 1,
            9 => bad.txs[1].truncate(33),
            _ => {
                bad.witnesses.pop();
            }
        }
        assert_eq!(
            app.process_proposal(bad).unwrap().status(),
            ProposalStatus::Reject,
            "{case}"
        );
    }
}

#[tokio::test]
async fn should_process_proposal_and_finalize_block_identically_with_or_without_witnesses() {
    let mut p = platform();
    let mut pairs = transfers(&mut p).await.to_vec();
    let addresses = Addresses::funded(&mut p);
    let address = addresses.p2pkh;
    pairs.push(
        address_transfer(&addresses.signer, address, 1)
            .await
            .sign_address_inputs_external_split(
                &BTreeMap::from([(address, AddressInput::P2pkh(()))]),
                &addresses.signer,
                VERSION,
            )
            .await
            .unwrap()
            .into_raw(VERSION)
            .unwrap(),
    );
    let owner = sender(&mut p, 919, dash_to_credits!(5.0));
    pairs.push(
        build_split_shield_from_identity_transition(
            &owner.identity,
            &test_orchard_recipient(),
            dash_to_credits!(0.01),
            1,
            &owner.signer,
            Some(&owner.transfer_key),
            0,
            &TestOrchardProver,
            [0; 36],
            None,
            VERSION,
        )
        .await
        .unwrap(),
    );
    ready(&mut p, VERSION);
    let app = FullAbciApplication::new(&p.platform);
    let r = process(&pairs);
    let mut invalid = pairs.clone();
    let bad = sign(
        super::mixed_shielded::signed_bad_proof(decode(invalid.last().unwrap()).transition),
        &owner.signer,
        &owner.transfer_key,
    )
    .await;
    *invalid.last_mut().unwrap() =
        RawStateTransition::split(&bad, Some(owner.transfer_key.key_type()), VERSION).unwrap();
    let invalid = process(&invalid);
    let proposal = app.prepare_proposal(prepare(&invalid, 100_000)).unwrap();
    assert_eq!(
        proposal.tx_records.last().unwrap().action(),
        TxAction::Removed
    );
    assert_eq!(
        app.process_proposal(invalid).unwrap().status(),
        ProposalStatus::Reject
    );
    let complete = app.process_proposal(r.clone()).unwrap();
    assert_eq!(complete.status(), ProposalStatus::Accept);
    assert_eq!(complete.tx_results.len(), pairs.len());
    assert!(complete
        .tx_results
        .iter()
        .all(|result| result.code == 0 && result.gas_used > 0));
    let replay = app.process_proposal(omitted(r.clone())).unwrap();
    assert_eq!(complete.encode_to_vec(), replay.encode_to_vec());
    let prepared = app.prepare_proposal(prepare(&r, 100_000)).unwrap();
    assert_eq!(prepared.tx_results, complete.tx_results);
    assert_eq!(prepared.app_hash, complete.app_hash);
    let mut bad = omitted(r.clone());
    let DecodedStateTransition::Legacy(mut legacy) = pairs[0].decode(None, VERSION).unwrap() else {
        panic!("expected legacy transfer")
    };
    legacy.set_signature(vec![0; 65].into());
    bad.txs[0] = legacy.serialize_to_bytes().unwrap();
    assert!(app
        .finalize_block(finalize(&p, &bad, complete.app_hash.clone()))
        .is_err());
    assert_eq!(p.state.load().last_committed_block_height(), 2);
    assert_eq!(
        app.process_proposal(bad).unwrap().status(),
        ProposalStatus::Reject
    );
    let mut wrong_root = complete.app_hash.clone();
    wrong_root[0] ^= 1;
    assert!(app.finalize_block(finalize(&p, &r, wrong_root)).is_err());
    assert_eq!(p.state.load().last_committed_block_height(), 2);
    app.finalize_block(finalize(&p, &r, complete.app_hash.clone()))
        .unwrap();
    assert_eq!(root(&p, VERSION).to_vec(), complete.app_hash);
}

#[tokio::test]
async fn should_finalize_block_from_an_accepted_context() {
    let mut p = platform();
    let pairs = transfers(&mut p).await;
    ready(&mut p, VERSION);
    let app = FullAbciApplication::new(&p.platform);
    let r = process(&pairs);
    let accepted = app.process_proposal(r.clone()).unwrap();
    assert_eq!(accepted.status(), ProposalStatus::Accept);
    app.finalize_block(finalize(&p, &r, accepted.app_hash.clone()))
        .unwrap();
    assert_eq!(root(&p, VERSION).to_vec(), accepted.app_hash);
}

#[tokio::test]
async fn should_reuse_process_proposal_only_for_the_same_witness_context() {
    let mut p = platform();
    let pairs = transfers(&mut p).await;
    ready(&mut p, VERSION);
    let app = FullAbciApplication::new(&p.platform);
    let mut r = process(&pairs);
    let mark_cached_response = || {
        app.block_execution_context
            .write()
            .unwrap()
            .as_mut()
            .unwrap()
            .proposer_results_mut()
            .unwrap()
            .response
            .app_hash = vec![9; 32];
    };
    let prepared = app.prepare_proposal(prepare(&r, 1000)).unwrap();
    mark_cached_response();
    assert_eq!(
        app.process_proposal(r.clone()).unwrap().app_hash,
        vec![9; 32]
    );
    assert_eq!(
        app.process_proposal(r.clone()).unwrap().app_hash,
        vec![9; 32]
    );
    r.witness_part_set_header.as_mut().unwrap().hash[0] ^= 1;
    assert_eq!(
        app.process_proposal(r.clone()).unwrap().app_hash,
        prepared.app_hash
    );
    mark_cached_response();
    assert_eq!(
        app.process_proposal(r.clone()).unwrap().app_hash,
        vec![9; 32]
    );
    let replay = omitted(r.clone());
    assert_eq!(
        app.process_proposal(replay.clone()).unwrap().app_hash,
        prepared.app_hash
    );
    mark_cached_response();
    assert_eq!(app.process_proposal(replay).unwrap().app_hash, vec![9; 32]);
    assert_eq!(
        app.process_proposal(r.clone()).unwrap().app_hash,
        prepared.app_hash
    );
    r = process(&pairs);
    for case in 0..3 {
        app.prepare_proposal(prepare(&r, 1000)).unwrap();
        mark_cached_response();
        let mut other = r.clone();
        match case {
            0 => other = omitted(other),
            1 => other.witnesses[1][0] ^= 1,
            _ => other.witness_part_set_header.as_mut().unwrap().hash[0] ^= 1,
        }
        let result = app.process_proposal(other).unwrap();
        assert_ne!(result.app_hash, vec![9; 32]);
        if case == 1 {
            assert_eq!(result.status(), ProposalStatus::Reject);
        }
    }
}

#[tokio::test]
async fn should_prepare_proposal_and_process_proposal_under_a_committed_pause() {
    let mut p = platform();
    let pairs = transfers(&mut p).await;
    let tx = p.drive.grove.start_transaction();
    p.store_consensus_params(
        &ConsensusParams {
            block: Some(BlockParams {
                max_witness_bytes: 0,
                ..Default::default()
            }),
            ..Default::default()
        },
        &tx,
        VERSION,
    )
    .unwrap();
    p.drive.grove.commit_transaction(tx).value.unwrap();
    ready(&mut p, VERSION);
    let app = FullAbciApplication::new(&p.platform);
    let r = process(&pairs[..2]);
    let prepared = app.prepare_proposal(prepare(&r, 1000)).unwrap();
    assert_eq!(prepared.tx_records[0].action(), TxAction::Unmodified);
    assert_eq!(prepared.tx_records[1].action(), TxAction::Delayed);
    for request in [r.clone(), omitted(r)] {
        assert_eq!(
            app.process_proposal(request).unwrap().status(),
            ProposalStatus::Reject
        );
    }
    assert_eq!(
        app.process_proposal(process(&pairs[..1])).unwrap().app_hash,
        prepared.app_hash
    );
}

#[tokio::test]
async fn should_prepare_proposal_and_process_proposal_as_legacy_before_activation() {
    for version in [PlatformVersion::get(15).unwrap(), &TEST_PLATFORM_V7] {
        let mut p = platform();
        let pairs = transfers(&mut p).await;
        ready(&mut p, version);
        let app = FullAbciApplication::new(&p.platform);
        let at_version = |mut r: RequestProcessProposal| {
            r.version.as_mut().unwrap().app = version.protocol_version.into();
            r.proposed_app_version = version.protocol_version.into();
            r
        };
        let r = at_version(process(&pairs[..2]));
        let prepared = app.prepare_proposal(prepare(&r, 1000)).unwrap();
        assert_eq!(prepared.tx_records[0].action(), TxAction::Unmodified);
        assert_eq!(prepared.tx_records[1].action(), TxAction::Removed);
        for request in [r.clone(), omitted(r)] {
            assert_eq!(
                app.process_proposal(request).unwrap().status(),
                ProposalStatus::Reject
            );
        }
        let legacy = app
            .process_proposal(at_version(process(&pairs[..1])))
            .unwrap();
        assert_eq!(legacy.status(), ProposalStatus::Accept);
        assert_eq!(legacy.app_hash, prepared.app_hash);
        assert_eq!(legacy.tx_results, prepared.tx_results);
    }
}

#[tokio::test]
async fn should_prepare_proposal_and_process_proposal_only_after_checking_possession() {
    let mut p = platform();
    ready(&mut p, VERSION);
    let app = FullAbciApplication::new(&p.platform);
    // A valid proof of possession permits charging the asset lock for this
    // refused creation. A bad proof must never reach that paid outcome.
    // BLS12_381 keys are a classical type a new identity may no longer register.
    let creation = create(904, KeyType::BLS12_381).await;
    let valid = RawStateTransition::split(&creation, None, VERSION).unwrap();
    let invalid = RawStateTransition::split(&with_tampered_proof(creation), None, VERSION).unwrap();
    let bad = process(&[invalid]);
    let proposal = app.prepare_proposal(prepare(&bad, 100_000)).unwrap();
    assert_eq!(proposal.tx_records[0].action(), TxAction::Removed);
    assert!(proposal.tx_results.is_empty());
    assert_eq!(
        app.process_proposal(bad).unwrap().status(),
        ProposalStatus::Reject
    );
    let good = process(&[valid]);
    let full = app.process_proposal(good.clone()).unwrap();
    assert_eq!(full.status(), ProposalStatus::Accept);
    assert_ne!(full.tx_results[0].code, 0);
    assert!(full.tx_results[0].gas_used > 0);
    let replay = app.process_proposal(omitted(good)).unwrap();
    assert_eq!(full.encode_to_vec(), replay.encode_to_vec());
}

#[tokio::test]
async fn should_keep_prepare_proposal_process_proposal_and_finalize_block_legacy_at_upgrade() {
    let mut p = platform().with_no_core_masternodes();
    let activated = PlatformVersion::latest();
    let pairs = transfers(&mut p).await;
    // Height three starts the next epoch, six seconds after genesis.
    p.config.execution.epoch_time_length_s = 6;
    let shipped = PlatformVersion::get(15).unwrap();
    ready(&mut p, shipped);
    // The epoch payout reads the fees and proposer counts of the two skipped blocks.
    let epoch = Epoch::default();
    let mut batch = GroveDbOpBatch::new();
    batch.push(epoch.update_processing_fee_pool_operation(0).unwrap());
    batch.push(epoch.update_proposer_block_count_operation(&[0; 32], 2));
    p.drive
        .grove_apply_batch(batch, false, None, &shipped.drive)
        .unwrap();
    fast_forward_to_block(&p, 1_003_000, 2, 1, 0, false);
    let mut state = p.state.load().as_ref().clone();
    state.set_next_epoch_protocol_version(activated.protocol_version);
    assert!(!state.split_form_active_at_height(3).unwrap());
    p.state.store(state.into());

    let app = FullAbciApplication::new(&p.platform);
    let mixed = process_at(&pairs[..2], activated);
    let mut request = prepare(&mixed, 1000);
    // ABCI reports the last committed app version, before the epoch change.
    request.version.as_mut().unwrap().app = shipped.protocol_version.into();
    let prepared = app.prepare_proposal(request).unwrap();
    assert_eq!(prepared.app_version, u64::from(activated.protocol_version));
    assert_eq!(prepared.tx_records[0].action(), TxAction::Unmodified);
    assert_eq!(prepared.tx_records[1].action(), TxAction::Removed);
    assert_eq!(
        app.process_proposal(mixed.clone()).unwrap().status(),
        ProposalStatus::Reject
    );

    // Tenderdash strips the header below consensus version three. Refusal must
    // happen during re-execution, before the computed app hash is compared.
    let mut stripped = mixed;
    stripped.witnesses.clear();
    stripped.witness_part_set_header = None;
    assert_eq!(
        app.process_proposal(stripped.clone()).unwrap().status(),
        ProposalStatus::Reject
    );
    let error = app
        .finalize_block(finalize(&p, &stripped, prepared.app_hash.clone()))
        .unwrap_err();
    assert!(
        error.error.contains("is not valid on this node"),
        "{error:?}"
    );
    assert_eq!(p.state.load().last_committed_block_height(), 2);

    let legacy = process_at(&pairs[..1], activated);
    let accepted = app.process_proposal(legacy.clone()).unwrap();
    assert_eq!(accepted.status(), ProposalStatus::Accept);
    assert_eq!(accepted.app_hash, prepared.app_hash);
    drop(app);

    // A fresh application has no cached execution to commit.
    let replay = FullAbciApplication::new(&p.platform);
    replay
        .finalize_block(finalize(&p, &legacy, accepted.app_hash.clone()))
        .unwrap();
    assert_eq!(root(&p, activated).to_vec(), accepted.app_hash);
    assert_eq!(
        p.state.load().current_protocol_version_in_consensus(),
        activated.protocol_version
    );
    assert!(p.state.load().split_form_active_at_height(4).unwrap());
}

#[tokio::test]
async fn should_exclude_a_split_transfer_signed_by_a_key_disabled_earlier_in_the_block() {
    for disable_signer in [false, true] {
        let mut p = platform();
        let mut owner = sender(&mut p, 45, dash_to_credits!(5.0));
        let recipient = sender(&mut p, 60, dash_to_credits!(1.0));
        let other = setup_add_key_to_identity(
            &mut p,
            &mut owner.identity,
            &mut owner.signer,
            47,
            3,
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
            None,
        );
        let key = &owner.transfer_key;
        owner.identity.set_revision(1);
        let update = IdentityUpdateTransition::try_from_identity_with_signer(
            &owner.identity,
            &0,
            vec![],
            vec![if disable_signer { key.id() } else { other.id() }],
            1,
            0,
            &owner.signer,
            VERSION,
            None,
        )
        .await
        .unwrap();
        let payment = transfer(
            owner.identity.id(),
            recipient.identity.id(),
            1_000_000,
            2,
            key.id(),
            &owner.signer,
            key,
        )
        .await;
        let pairs = [
            RawStateTransition {
                transaction: update.serialize_to_bytes().unwrap(),
                witness: None,
            },
            RawStateTransition::split(
                &sign(payment, &owner.signer, key).await,
                Some(key.key_type()),
                VERSION,
            )
            .unwrap(),
        ];
        ready(&mut p, VERSION);
        let app = FullAbciApplication::new(&p.platform);
        let request = process(&pairs);
        let result = app.prepare_proposal(prepare(&request, i64::MAX)).unwrap();
        assert_eq!(result.tx_records[0].action(), TxAction::Unmodified);
        assert_eq!(result.tx_results[0].code, 0);
        let status = app.process_proposal(request).unwrap().status();
        if disable_signer {
            assert_eq!(result.tx_records[1].action(), TxAction::Removed);
            assert!(result.tx_records[1].witness.is_empty());
            assert_eq!(result.tx_results.len(), 1);
            assert_eq!(status, ProposalStatus::Reject);
        } else {
            assert_eq!(result.tx_records[1].action(), TxAction::Unmodified);
            assert_eq!(result.tx_results[1].code, 0);
            assert_eq!(status, ProposalStatus::Accept);
        }
    }
}
