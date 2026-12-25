//! Drive the split atomic batch through the ABCI handlers while the production cap is closed.

#[allow(dead_code)]
#[path = "strategy_tests/witness_blocks.rs"]
mod witness_blocks;

use dapi_grpc::drive::v0::GetProofsRequest;
use dpp::block::block_info::BlockInfo;
use dpp::block::epoch::Epoch;
use dpp::block::extended_block_info::v0::ExtendedBlockInfoV0;
use dpp::bls::SecretKey;
use dpp::core_types::validator_set::{v0::ValidatorSetV0, ValidatorSet};
use dpp::dashcore::{BlockHash, ChainLock};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
use dpp::data_contract::document_type::random_document::{
    CreateRandomDocument, DocumentFieldFillSize, DocumentFieldFillType,
};
use dpp::document::DocumentV0Setters;
use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
use dpp::identity::identity_nonce::IDENTITY_NONCE_VALUE_FILTER;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::Identity;
use dpp::platform_value::string_encoding::{decode, Encoding};
use dpp::platform_value::{Bytes32, Value};
use dpp::prelude::{DataContract, Identifier, IdentityNonce};
use dpp::state_transition::batch_transition::{
    accessors::DocumentsBatchTransitionAccessorsV0, batched_transition::BatchedTransition,
    methods::v0::DocumentsBatchTransitionMethodsV0, methods::v1::DocumentsBatchTransitionMethodsV1,
    BatchTransition, BatchTransitionV1,
};
use dpp::state_transition::proof_result::{
    BatchItemKind, EntryState, StateKey, StateTransitionProofResult, StateValue,
};
use dpp::state_transition::split_form::{slot_message, split_signed_part, RawStateTransition};
use dpp::state_transition::StateTransition;
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dpp::tokens::calculate_token_id;
use dpp::version::PlatformVersion;
use drive::drive::credit_pools::epochs::operations_factory::EpochOperations;
use drive::drive::credit_pools::operations::update_unpaid_epoch_index_operation;
use drive::drive::Drive;
use drive::grovedb::Transaction;
use drive::query::DriveDocumentQuery;
use drive::util::batch::grovedb_op_batch::GroveDbOpBatchV0Methods;
use drive::util::batch::GroveDbOpBatch;
use drive_abci::abci::app::{ConsensusAbciApplication, FullAbciApplication};
use drive_abci::config::{PlatformConfig, PlatformTestConfig};
use drive_abci::platform_types::platform_state::PlatformStateV0Methods;
use drive_abci::rpc::core::MockCoreRPCLike;
use drive_abci::test::helpers::execution_proofs::{
    register_state_transition_execution_proof, state_transition_execution_proof, ProofsAroundBlock,
};
use drive_abci::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use rand::{rngs::StdRng, SeedableRng};
use simple_signer::signer::SimpleSigner;
use std::sync::{Arc, Once};
use tenderdash_abci::proto::abci::{
    response_process_proposal::ProposalStatus, tx_record::TxAction, ExecTxResult,
    RequestPrepareProposal, RequestProcessProposal,
};
use tenderdash_abci::Application;

const GENESIS_MS: u64 = 1_000_000;
const START_BALANCE: u64 = 100_000_000_000;
type App<'a> = FullAbciApplication<'a, MockCoreRPCLike>;
type Platform = TempPlatform<MockCoreRPCLike>;

fn default_config() -> PlatformConfig {
    PlatformConfig {
        block_spacing_ms: 3000,
        testing_configs: PlatformTestConfig::default_minimal_verifications(),
        ..PlatformConfig::default_local()
    }
}

fn setup(
    owner: &Identity,
    contract: &DataContract,
    platform_version: &PlatformVersion,
) -> Platform {
    setup_with(default_config(), owner, contract, &|_| {}, platform_version)
}

fn setup_with(
    config: PlatformConfig,
    owner: &Identity,
    contract: &DataContract,
    change: &dyn Fn(&Platform),
    platform_version: &PlatformVersion,
) -> Platform {
    let mut platform = TestPlatformBuilder::new()
        .with_config(config)
        .with_initial_protocol_version(platform_version.protocol_version)
        .build_with_mock_rpc()
        .set_genesis_state_with_activation_info(GENESIS_MS, 1);
    platform
        .core_rpc
        .expect_get_best_chain_lock()
        .returning(|| {
            Ok(ChainLock {
                block_height: 1,
                block_hash: BlockHash::all_zeros(),
                signature: [0; 96].into(),
            })
        });
    let mut state = platform.state.load_full().as_ref().clone();
    let quorum_hash = state.current_validator_set_quorum_hash();
    state.validator_sets_mut().insert(
        quorum_hash,
        ValidatorSet::V0(ValidatorSetV0 {
            quorum_hash,
            quorum_index: None,
            core_height: 1,
            members: Default::default(),
            threshold_public_key: SecretKey::random(StdRng::seed_from_u64(3)).public_key(),
        }),
    );
    platform.drive.set_genesis_time(GENESIS_MS);
    platform
        .drive
        .add_new_identity(
            owner.clone(),
            false,
            &BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .unwrap();
    platform
        .drive
        .insert_contract(contract, BlockInfo::default(), true, None, platform_version)
        .unwrap();

    platform
        .drive
        .add_to_system_credits(owner.balance(), None, platform_version)
        .unwrap();

    let epoch = Epoch::new(0).unwrap();
    let mut ops = GroveDbOpBatch::new();
    epoch.add_init_current_operations(
        1000,
        1,
        1,
        GENESIS_MS,
        platform_version.protocol_version,
        &mut ops,
    );
    ops.push(update_unpaid_epoch_index_operation(0));
    platform
        .drive
        .grove_apply_batch(ops, false, None, &platform_version.drive)
        .unwrap();

    change(&platform);

    // Anchor the committed Drive state before running the first proposal.
    state.set_last_committed_block_info(Some(
        ExtendedBlockInfoV0 {
            basic_info: BlockInfo {
                time_ms: GENESIS_MS + 3000,
                height: 2,
                core_height: 1,
                epoch,
            },
            app_hash: platform
                .drive
                .grove
                .root_hash(None, &platform_version.drive.grove_version)
                .unwrap()
                .unwrap(),
            quorum_hash: [0; 32],
            block_id_hash: [2; 32],
            proposer_pro_tx_hash: [0; 32],
            signature: [0; 96],
            round: 0,
        }
        .into(),
    ));
    platform.state.store(state.into());
    platform
}

fn contract(owner: &Identity, platform_version: &PlatformVersion) -> DataContract {
    let mut schema: serde_json::Value = serde_json::from_str(include_str!(
        "supporting_files/contract/note/note-contract-keep-history.json"
    ))
    .unwrap();
    schema["ownerId"] = owner.id().to_string(Encoding::Base58).into();
    schema["documentSchemas"]["note"]["indices"][0]["unique"] = true.into();
    DataContract::from_json(schema, false, platform_version).unwrap()
}

async fn signed_batch(
    owner: &Identity,
    signer: &SimpleSigner,
    contract: &DataContract,
    tags: [&str; 2],
    first_nonce: u64,
    platform_version: &PlatformVersion,
) -> RawStateTransition {
    let key = owner.get_public_key_by_id(1).unwrap();
    let ty = contract.document_type_for_name("note").unwrap();
    let mut rng = StdRng::seed_from_u64(first_nonce);
    let mut transitions = Vec::new();
    for (nonce, tag) in (first_nonce..).zip(tags) {
        let entropy = Bytes32::random_with_rng(&mut rng);
        let mut note = ty
            .random_document_with_identifier_and_entropy(
                &mut rng,
                owner.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .unwrap();
        note.set("tag", Value::Text(tag.to_owned()));
        note.set_id_for_creation(ty, &entropy.0, nonce, platform_version)
            .unwrap();
        let StateTransition::Batch(singleton) =
            BatchTransition::new_document_creation_transition_from_document(
                note,
                ty,
                entropy.0,
                key,
                nonce,
                0,
                None,
                signer,
                platform_version,
                None,
            )
            .await
            .unwrap()
        else {
            panic!("expected a document batch");
        };
        transitions.extend(
            singleton
                .transitions_iter()
                .map(|item| item.to_owned_transition()),
        );
    }

    sign_items(owner, signer, transitions, platform_version).await
}

/// One batch of some items, in split form.
async fn sign_items(
    owner: &Identity,
    signer: &SimpleSigner,
    transitions: Vec<BatchedTransition>,
    platform_version: &PlatformVersion,
) -> RawStateTransition {
    let key = owner.get_public_key_by_id(1).unwrap();
    let mut batch: StateTransition = BatchTransition::V1(BatchTransitionV1 {
        owner_id: owner.id(),
        transitions,
        signature_public_key_id: key.id(),
        ..Default::default()
    })
    .into();
    let signable = slot_message(&split_signed_part(&batch, platform_version).unwrap(), 0).unwrap();
    batch.set_signature(signer.sign(key, &signable).await.unwrap());
    RawStateTransition::split(&batch, Some(key.key_type()), platform_version).unwrap()
}

fn prepare(request: &RequestProcessProposal) -> RequestPrepareProposal {
    RequestPrepareProposal {
        txs: request.txs.clone(),
        witnesses: request.witnesses.clone(),
        max_witness_bytes: 100_000,
        max_tx_bytes: 1_000_000,
        height: request.height,
        time: request.time,
        core_chain_locked_height: request.core_chain_locked_height,
        proposer_pro_tx_hash: request.proposer_pro_tx_hash.clone(),
        quorum_hash: request.quorum_hash.clone(),
        proposed_app_version: request.proposed_app_version,
        version: request.version,
        ..Default::default()
    }
}

#[derive(Debug, PartialEq, Eq)]
struct BatchOutcome {
    balance: u64,
    document_count: usize,
    contract_nonce: IdentityNonce,
}

fn outcome(
    platform: &Platform,
    transaction: Option<&Transaction>,
    owner: &Identity,
    contract: &DataContract,
    platform_version: &PlatformVersion,
) -> BatchOutcome {
    let balance = platform
        .drive
        .fetch_identity_balance(owner.id().to_buffer(), transaction, platform_version)
        .unwrap()
        .unwrap();
    let mut query = DriveDocumentQuery::any_item_query(
        contract,
        contract.document_type_for_name("note").unwrap(),
    );
    query.limit = Some(10);
    let documents = query
        .execute_raw_results_no_proof(&platform.drive, None, transaction, platform_version)
        .unwrap()
        .0;
    let contract_nonce = platform
        .drive
        .fetch_identity_contract_nonce(
            owner.id().to_buffer(),
            contract.id().to_buffer(),
            true,
            transaction,
            platform_version,
        )
        .unwrap()
        .unwrap_or_default()
        & IDENTITY_NONCE_VALUE_FILTER;
    BatchOutcome {
        balance,
        document_count: documents.len(),
        contract_nonce,
    }
}

fn refusal_item_index(result: &ExecTxResult) -> ciborium::Value {
    let detail = decode(&result.info, Encoding::Base64).unwrap();
    let value: ciborium::Value = ciborium::from_reader(detail.as_slice()).unwrap();
    let error = &value.as_map().unwrap()[0].1;
    error
        .as_map()
        .unwrap()
        .iter()
        .find(|(key, _)| key.as_text() == Some("itemIndex"))
        .expect("paid refusal should report an item index")
        .1
        .clone()
}

/// The split version with the cap on a batch's items opened and its execution enabled. The
/// tests of this file share it: the mock versions of a process are replaced once.
fn open_cap_version() -> &'static PlatformVersion {
    static REPLACED: Once = Once::new();
    REPLACED.call_once(|| {
        let mut version = witness_blocks::VERSION.clone();
        version.system_limits.max_transitions_in_documents_batch = 10;
        version
            .drive_abci
            .methods
            .state_transition_processing
            .process_batch = Some(0);
        PlatformVersion::replace_test_versions(vec![version]);
    });
    PlatformVersion::get(witness_blocks::VERSION.protocol_version).unwrap()
}

fn committed_root(platform: &Platform, platform_version: &PlatformVersion) -> [u8; 32] {
    platform
        .drive
        .grove
        .root_hash(None, &platform_version.drive.grove_version)
        .unwrap()
        .unwrap()
}

/// The state of the one key each item of a verified batch names.
fn note_states(result: StateTransitionProofResult, contract: &DataContract) -> Vec<EntryState> {
    let StateTransitionProofResult::VerifiedBatchFinalState(state) = result else {
        panic!("expected the keys of a batch, got {result:?}");
    };
    assert!(state.batch_entries.is_empty());
    state
        .items
        .into_iter()
        .enumerate()
        .map(|(index, mut item)| {
            assert_eq!(usize::from(item.item_index), index);
            assert_eq!(item.kind, BatchItemKind::DocumentCreate);
            assert_eq!(item.entries.len(), 1);
            let entry = item.entries.remove(0);
            assert!(
                matches!(
                    &entry.key,
                    StateKey::Document { contract_id, document_type, contested: false, .. }
                        if *contract_id == contract.id() && document_type == "note"
                ),
                "{:?}",
                entry.key
            );
            entry.state
        })
        .collect()
}

#[tokio::test]
async fn should_prove_the_state_before_and_after_the_block_of_a_registered_batch_of_two_items() {
    let platform_version = open_cap_version();
    let (mut owner, signer, _) = witness_blocks::create(12).await;
    owner.set_balance(START_BALANCE);
    let contract = contract(&owner, platform_version);
    let platform = setup(&owner, &contract, platform_version);

    let batch = signed_batch(
        &owner,
        &signer,
        &contract,
        ["first", "second"],
        1,
        platform_version,
    )
    .await;
    let hash = batch.id();
    let transaction = batch.transaction.clone();
    let state_transition =
        StateTransition::deserialize_committed_for_proof(&transaction, platform_version).unwrap();
    let StateTransition::Batch(items) = &state_transition else {
        panic!("expected a batch");
    };
    assert_eq!(items.transitions_len(), 2);

    // A client that waits for the batch asks for the pair before the batch's block is finalized
    register_state_transition_execution_proof(&platform, hash, [9; 16]);

    let height = 3;
    let request = witness_blocks::proposal(height, GENESIS_MS + 3000 * 2, vec![batch]);
    let root_before = committed_root(&platform, platform_version);
    let prepared = {
        let app = App::new(&platform.platform);
        app.prepare_proposal(prepare(&request)).unwrap()
    };
    assert_eq!(prepared.tx_results[0].code, 0, "{prepared:?}");
    // The node proves the batch's keys while it finalizes the block: before it commits the
    // block, and again after
    let app = App::new(&platform.platform);
    app.finalize_block(witness_blocks::finalize(
        &platform.config.abci.chain_id,
        &request,
        prepared.app_hash.clone(),
    ))
    .unwrap();
    let root_after = committed_root(&platform, platform_version);
    assert_eq!(prepared.app_hash, root_after);
    assert_ne!(root_before, root_after);

    let ProofsAroundBlock { before, after } = state_transition_execution_proof(&platform, &hash)
        .expect("expected the node to keep the pair of a batch of two items");
    assert_eq!(before.1.height, 2);
    assert_eq!(after.1.height, 3);

    // The side after the block is the answer of a wait for the batch that asked for no pair:
    // Drive's proof of the batch at the same block
    let answered = platform
        .query_proofs(
            GetProofsRequest {
                state_transition: transaction,
            },
            &platform.state.load(),
            platform_version,
        )
        .unwrap()
        .into_data()
        .unwrap();
    assert_eq!(answered.proof.as_ref(), Some(&after.0));
    assert_eq!(answered.metadata.as_ref(), Some(&after.1));

    let lookup = |id: &Identifier| Ok((*id == contract.id()).then(|| Arc::new(contract.clone())));
    let block_info = BlockInfo {
        time_ms: after.1.time_ms,
        height: after.1.height,
        core_height: after.1.core_chain_locked_height,
        epoch: Default::default(),
    };

    // After the block: both notes, and the owner's balance less the fee
    let (root, executed) = Drive::verify_state_transition_was_executed_with_proof(
        &state_transition,
        &block_info,
        &after.0.grovedb_proof,
        &lookup,
        platform_version,
    )
    .expect("expected the proof of the state after the block to verify");
    assert_eq!(root, root_after);
    let balance_after = executed
        .owner_balance()
        .expect("expected the owner's balance");
    assert!(balance_after < START_BALANCE);
    let notes_after = note_states(executed.into_result(), &contract);
    assert_eq!(notes_after.len(), 2);
    assert!(notes_after
        .iter()
        .all(|state| matches!(state, EntryState::Value(StateValue::Document(_)))));

    // Before it: the same query a block earlier, with neither note and the balance untouched
    let (root, prior) = Drive::verify_state_transition_prior_state_with_proof(
        &state_transition,
        &block_info,
        &before.0.grovedb_proof,
        &lookup,
        platform_version,
        platform_version,
    )
    .expect("expected the proof of the state before the block to verify")
    .expect("expected the state before a batch of two items to be read");
    assert_eq!(root, root_before);
    assert_eq!(prior.owner_balance(), Some(START_BALANCE));
    assert_eq!(
        note_states(prior.into_result(), &contract),
        vec![EntryState::Absent, EntryState::Absent]
    );

    // Neither side reads as the other: each is of its own block's root
    let (root, _) = Drive::verify_state_transition_prior_state_with_proof(
        &state_transition,
        &block_info,
        &after.0.grovedb_proof,
        &lookup,
        platform_version,
        platform_version,
    )
    .unwrap()
    .unwrap();
    assert_eq!(root, root_after);
}

#[tokio::test]
async fn should_replay_atomic_success_and_late_paid_refusal_with_or_without_witnesses() {
    let platform_version = open_cap_version();
    let (mut owner, signer, _) = witness_blocks::create(11).await;
    owner.set_balance(START_BALANCE);
    let contract = contract(&owner, platform_version);
    let platform = setup(&owner, &contract, platform_version);

    for (height, nonce, tags, code, expected_contract_nonce) in [
        (3, 1, ["first", "second"], 0, 2),
        (4, 3, ["conflict", "conflict"], 40105, 3),
    ] {
        let batch = signed_batch(&owner, &signer, &contract, tags, nonce, platform_version).await;
        let request =
            witness_blocks::proposal(height, GENESIS_MS + 3000 * (height as u64 - 1), vec![batch]);
        let before = outcome(&platform, None, &owner, &contract, platform_version);

        let (prepared, expected) = {
            let app = App::new(&platform.platform);
            let prepared = app.prepare_proposal(prepare(&request)).unwrap();
            assert_eq!(prepared.tx_records.len(), 1, "{prepared:?}");
            let record = &prepared.tx_records[0];
            assert_eq!(record.action(), TxAction::Unmodified);
            assert_eq!(record.tx, request.txs[0]);
            assert_eq!(record.witness, request.witnesses[0]);
            let [result] = prepared.tx_results.as_slice() else {
                panic!("expected one result: {prepared:?}");
            };
            assert_eq!(result.code, code, "{result:?}");
            assert!(result.gas_used > 0, "{result:?}");
            if code != 0 {
                assert_eq!(refusal_item_index(result), ciborium::Value::from(1));
            }
            let tx = app.transaction.read().unwrap();
            let after = outcome(&platform, tx.as_ref(), &owner, &contract, platform_version);
            assert!(after.balance < before.balance);
            assert_eq!(after.document_count, 2);
            assert_eq!(after.contract_nonce, expected_contract_nonce);
            (prepared, after)
        };

        for request in [
            request.clone(),
            RequestProcessProposal {
                witnesses: vec![],
                witnesses_omitted: true,
                ..request.clone()
            },
        ] {
            // Fresh contexts rule out accepting either request from a cached proposal.
            let app = App::new(&platform.platform);
            let processed = app.process_proposal(request).unwrap();
            assert_eq!(processed.status(), ProposalStatus::Accept, "{processed:?}");
            assert_eq!(processed.app_hash, prepared.app_hash);
            assert_eq!(processed.tx_results, prepared.tx_results);
            let tx = app.transaction.read().unwrap();
            assert_eq!(
                outcome(&platform, tx.as_ref(), &owner, &contract, platform_version),
                expected
            );
        }

        // A fresh finalizer has to execute the block from the header and transaction bytes.
        // Its ABCI response contains no tx_results, so read back the committed root and state.
        let app = App::new(&platform.platform);
        app.finalize_block(witness_blocks::finalize(
            &platform.config.abci.chain_id,
            &request,
            prepared.app_hash.clone(),
        ))
        .unwrap();
        let root = platform
            .drive
            .grove
            .root_hash(None, &platform_version.drive.grove_version)
            .unwrap()
            .unwrap();
        assert_eq!(prepared.app_hash, root);
        let state = platform.state.load();
        assert_eq!(state.last_committed_block_app_hash(), Some(root));
        assert_eq!(state.last_committed_block_height(), height as u64);
        assert_eq!(
            outcome(&platform, None, &owner, &contract, platform_version),
            expected
        );
    }
}

/// What a node makes of an order: its root, and the action and result for each transaction.
type Completed = (Vec<u8>, Vec<(i32, u32, i64)>);

/// A setting, and how to give it another value.
type Setting<'a> = (&'a str, &'a dyn Fn(&mut PlatformConfig));

/// The settings of a node that still change what it makes of these batches: the first one what is
/// left out, the second one the fees. No environment variable reaches them. The three that need other
/// data have a test of their own below.
const CHANGE_THE_RESULT: [&str; 2] = ["proposer_batch_rewind_limit", "has_raw_enabled"];

#[tokio::test]
async fn should_complete_an_order_alike_on_nodes_with_other_settings() {
    let platform_version = open_cap_version();
    let (mut owner, signer, _) = witness_blocks::create(13).await;
    owner.set_balance(START_BALANCE);
    let contract = contract(&owner, platform_version);
    let mut order = Vec::new();
    for (nonce, tags) in [
        (1, ["first", "second"]),
        (3, ["conflict", "conflict"]),
        (4, ["third", "fourth"]),
    ] {
        order.push(signed_batch(&owner, &signer, &contract, tags, nonce, platform_version).await);
    }
    let request = prepare(&witness_blocks::proposal(3, GENESIS_MS + 6000, order));
    let complete = |change: &dyn Fn(&mut PlatformConfig)| -> Completed {
        let mut config = default_config();
        change(&mut config);
        let platform = setup_with(config, &owner, &contract, &|_| {}, platform_version);
        let app = ConsensusAbciApplication::new(&platform.platform);
        let response = app.complete_order(request.clone(), None).unwrap();
        let mut results = response.tx_results.iter();
        let records = response.tx_records.iter().map(|record| {
            let is_kept = record.action() == TxAction::Unmodified;
            let result = is_kept.then(|| results.next().unwrap());
            let (code, gas) = result.map_or((0, 0), |result| (result.code, result.gas_used));
            (record.action, code, gas)
        });
        (response.app_hash.clone(), records.collect())
    };

    let expected = complete(&|_| {});
    let settings: [Setting; 12] = [
        ("proposer_tx_processing_time_limit", &|config| {
            config.abci.proposer_tx_processing_time_limit = Some(0)
        }),
        ("proposer_batch_rewind_limit", &|config| {
            config.abci.proposer_batch_rewind_limit = 1
        }),
        ("verify_sum_trees", &|config| {
            config.execution.verify_sum_trees ^= true
        }),
        ("verify_token_sum_trees", &|config| {
            config.execution.verify_token_sum_trees ^= true
        }),
        ("use_document_triggers", &|config| {
            config.execution.use_document_triggers ^= true
        }),
        ("batching_consistency_verification", &|config| {
            config.drive.batching_consistency_verification ^= true
        }),
        ("has_raw_enabled", &|config| {
            config.drive.has_raw_enabled ^= true
        }),
        ("default_query_limit", &|config| {
            config.drive.default_query_limit = 1
        }),
        ("max_query_limit", &|config| {
            config.drive.max_query_limit = 1
        }),
        ("data_contracts_global_cache_size", &|config| {
            config.drive.data_contracts_global_cache_size = 1
        }),
        ("block_spacing_ms", &|config| config.block_spacing_ms = 1),
        ("rejections_path", &|config| config.rejections_path = None),
    ];
    let differ: Vec<_> = settings
        .iter()
        .filter(|(name, change)| {
            let completed = complete(change);
            if completed != expected {
                println!("{name}: {completed:?} instead of {expected:?}");
            }
            completed != expected
        })
        .map(|(name, _)| *name)
        .collect();
    assert_eq!(differ, CHANGE_THE_RESULT);
}

/// The items of a batch that was made for them alone.
fn items(batch: StateTransition) -> Vec<BatchedTransition> {
    let StateTransition::Batch(batch) = batch else {
        panic!("expected a batch");
    };
    let items = batch.transitions_iter();
    items.map(|item| item.to_owned_transition()).collect()
}

#[tokio::test]
async fn should_change_an_order_only_by_triggers_or_a_broken_state_when_the_checks_are_off() {
    let platform_version = open_cap_version();
    let (mut owner, signer, _) = witness_blocks::create(14).await;
    let (mut other, _, _) = witness_blocks::create(15).await;
    owner.set_balance(START_BALANCE);
    other.set_balance(START_BALANCE);
    let mut schema: serde_json::Value = serde_json::from_str(include_str!(
        "supporting_files/contract/basic-token/basic-token.json"
    ))
    .unwrap();
    schema["ownerId"] = owner.id().to_string(Encoding::Base58).into();
    let contract = DataContract::from_json(schema, false, platform_version).unwrap();
    let token = Identifier::from(calculate_token_id(contract.id().as_bytes(), 0));
    let key = owner.get_public_key_by_id(1).unwrap();

    let mint = BatchTransition::new_token_mint_transition(
        token,
        owner.id(),
        contract.id(),
        0,
        50,
        Some(owner.id()),
        None,
        None,
        key,
        1,
        0,
        &signer,
        platform_version,
        None,
    );
    let transfer = BatchTransition::new_token_transfer_transition(
        token,
        owner.id(),
        contract.id(),
        0,
        30,
        other.id(),
        None,
        None,
        None,
        key,
        2,
        0,
        &signer,
        platform_version,
        None,
    );
    // Nothing but a trigger keeps users from sharing rewards of masternodes.
    let rewards =
        load_system_data_contract(SystemDataContract::MasternodeRewards, platform_version).unwrap();
    let ty = rewards.document_type_for_name("rewardShare").unwrap();
    let mut rng = StdRng::seed_from_u64(9);
    let entropy = Bytes32::random_with_rng(&mut rng);
    let mut share = ty
        .random_document_with_identifier_and_entropy(
            &mut rng,
            owner.id(),
            entropy,
            DocumentFieldFillType::DoNotFillIfNotRequired,
            DocumentFieldFillSize::AnyDocumentFillSize,
            platform_version,
        )
        .unwrap();
    share.set("payToId", Value::Identifier(other.id().to_buffer()));
    share.set("percentage", Value::U16(100));
    share
        .set_id_for_creation(ty, &entropy.0, 1, platform_version)
        .unwrap();
    let share = BatchTransition::new_document_creation_transition_from_document(
        share,
        ty,
        entropy.0,
        key,
        1,
        0,
        None,
        &signer,
        platform_version,
        None,
    );
    let batches = [
        mint.await.unwrap(),
        transfer.await.unwrap(),
        share.await.unwrap(),
    ];
    let mut order = Vec::new();
    for batch in batches {
        order.push(sign_items(&owner, &signer, items(batch), platform_version).await);
    }
    let request = prepare(&witness_blocks::proposal(3, GENESIS_MS + 6000, order));

    let complete = |change: &dyn Fn(&mut PlatformConfig), damage: &dyn Fn(&Platform)| {
        let mut config = default_config();
        config.execution.use_document_triggers = true;
        config.execution.verify_sum_trees = true;
        config.execution.verify_token_sum_trees = true;
        change(&mut config);
        let begin = |platform: &Platform| {
            let drive = &platform.drive;
            drive
                .add_new_identity(
                    other.clone(),
                    false,
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .unwrap();
            drive
                .add_to_system_credits(other.balance(), None, platform_version)
                .unwrap();
            damage(platform);
        };
        let platform = setup_with(config, &owner, &contract, &begin, platform_version);
        let app = ConsensusAbciApplication::new(&platform.platform);
        let response = app.complete_order(request.clone(), None);
        response
            .map(|response| {
                let codes = response.tx_results.iter().map(|result| result.code);
                (response.app_hash.clone(), codes.collect::<Vec<_>>())
            })
            .map_err(|exception| exception.error)
    };
    let without_triggers = |config: &mut PlatformConfig| {
        config.execution.use_document_triggers = false;
    };
    let without_credits = |config: &mut PlatformConfig| {
        config.execution.verify_sum_trees = false;
    };
    let without_tokens = |config: &mut PlatformConfig| {
        config.execution.verify_token_sum_trees = false;
    };

    // The mint and the transfer change balances of tokens, and the fees those of credits.
    let expected = complete(&|_| {}, &|_| {}).unwrap();
    // 40500 is the error of a trigger.
    assert_eq!(expected.1, [0, 0, 40500]);
    assert_eq!(complete(&without_credits, &|_| {}).unwrap(), expected);
    assert_eq!(complete(&without_tokens, &|_| {}).unwrap(), expected);
    let trusting = complete(&without_triggers, &|_| {}).unwrap();
    assert_eq!(trusting.1, [0, 0, 0]);
    assert_ne!(trusting.0, expected.0);

    // A node that does not check goes on where the others stop.
    let more_credits = |platform: &Platform| {
        let drive = &platform.drive;
        drive
            .add_to_system_credits(1, None, platform_version)
            .unwrap();
    };
    let error = complete(&|_| {}, &more_credits).unwrap_err();
    assert!(error.contains("credits are not balanced"), "{error}");
    assert!(complete(&without_credits, &more_credits).is_ok());
    let more_tokens = |platform: &Platform| {
        let drive = &platform.drive;
        drive
            .add_to_identity_token_balance(
                token.to_buffer(),
                owner.id().to_buffer(),
                1,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .unwrap();
    };
    let error = complete(&|_| {}, &more_tokens).unwrap_err();
    assert!(error.contains("tokens are not balanced"), "{error}");
    assert!(complete(&without_tokens, &more_tokens).is_ok());
}
