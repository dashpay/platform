//! Drive the split atomic batch through the ABCI handlers while the production cap is closed.

#[allow(dead_code)]
#[path = "strategy_tests/witness_blocks.rs"]
mod witness_blocks;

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
use dpp::prelude::{DataContract, IdentityNonce};
use dpp::state_transition::batch_transition::{
    accessors::DocumentsBatchTransitionAccessorsV0, methods::v0::DocumentsBatchTransitionMethodsV0,
    BatchTransition, BatchTransitionV1,
};
use dpp::state_transition::split_form::{split_signed_part, RawStateTransition};
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive::drive::credit_pools::epochs::operations_factory::EpochOperations;
use drive::drive::credit_pools::operations::update_unpaid_epoch_index_operation;
use drive::grovedb::Transaction;
use drive::query::DriveDocumentQuery;
use drive::util::batch::grovedb_op_batch::GroveDbOpBatchV0Methods;
use drive::util::batch::GroveDbOpBatch;
use drive_abci::abci::app::FullAbciApplication;
use drive_abci::config::{PlatformConfig, PlatformTestConfig};
use drive_abci::platform_types::platform_state::PlatformStateV0Methods;
use drive_abci::rpc::core::MockCoreRPCLike;
use drive_abci::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use rand::{rngs::StdRng, SeedableRng};
use simple_signer::signer::SimpleSigner;
use tenderdash_abci::proto::abci::{
    response_process_proposal::ProposalStatus, tx_record::TxAction, ExecTxResult,
    RequestPrepareProposal, RequestProcessProposal,
};
use tenderdash_abci::Application;

const GENESIS_MS: u64 = 1_000_000;
const START_BALANCE: u64 = 100_000_000_000;
type App<'a> = FullAbciApplication<'a, MockCoreRPCLike>;
type Platform = TempPlatform<MockCoreRPCLike>;

fn setup(
    owner: &Identity,
    contract: &DataContract,
    platform_version: &PlatformVersion,
) -> Platform {
    let mut platform = TestPlatformBuilder::new()
        .with_config(PlatformConfig {
            block_spacing_ms: 3000,
            testing_configs: PlatformTestConfig::default_minimal_verifications(),
            ..PlatformConfig::default_local()
        })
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

    let mut batch: StateTransition = BatchTransition::V1(BatchTransitionV1 {
        owner_id: owner.id(),
        transitions,
        signature_public_key_id: key.id(),
        ..Default::default()
    })
    .into();
    let signable = split_signed_part(&batch, platform_version).unwrap();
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

#[tokio::test]
async fn should_replay_atomic_success_and_late_paid_refusal_with_or_without_witnesses() {
    let mut version = witness_blocks::VERSION.clone();
    version.system_limits.max_transitions_in_documents_batch = 10;
    version
        .drive_abci
        .methods
        .state_transition_processing
        .process_batch = Some(0);
    PlatformVersion::replace_test_versions(vec![version]);
    let platform_version = PlatformVersion::get(witness_blocks::VERSION.protocol_version).unwrap();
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
