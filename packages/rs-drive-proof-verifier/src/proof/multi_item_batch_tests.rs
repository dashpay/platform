use super::verify_state_transition_proof_outcome_for_query_version;
use crate::block_proof::fixtures::{
    header_of, owner_answer_of, quorum_public_key, signed_proof, QUORUM_HASH,
};
use crate::block_proof::{header_time_ms, proof_parts, BlockProofError};
use crate::proof::state_before_block::{
    verify_state_before_block_for_query_version, verify_state_transition_result_around_block,
    StateBeforeBlockVerification,
};
use crate::{ContextProvider, ContextProviderError, Error, FromProof};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    wait_for_state_transition_result_response_v0::Result as V0Result,
    wait_for_state_transition_result_response_v1::{Result as V1Result, TransactionReceipt},
    StateBeforeBlock as StateBeforeBlockProto, Version, WaitForStateTransitionResultResponseV0,
    WaitForStateTransitionResultResponseV1,
};
use dapi_grpc::platform::v0::{
    BroadcastStateTransitionRequest, Proof, ResponseMetadata, TenderdashBlockProof,
    WaitForStateTransitionResultResponse,
};
use dpp::bls;
use dpp::dashcore::Network;
use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
use dpp::data_contract::associated_token::token_configuration::TokenConfiguration;
use dpp::data_contract::associated_token::token_keeps_history_rules::v0::TokenKeepsHistoryRulesV0;
use dpp::data_contract::associated_token::token_keeps_history_rules::TokenKeepsHistoryRules;
use dpp::data_contract::config::DataContractConfig;
use dpp::data_contract::v1::DataContractV1;
use dpp::data_contract::DataContract;
use dpp::prelude::{CoreBlockHeight, Identifier};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::batch_transition::batched_transition::token_mint_transition::{
    TokenMintTransition, TokenMintTransitionV0,
};
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransition;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
use dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
use dpp::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use dpp::state_transition::proof_result::{
    BatchItemKind, EntryState, StateKey, StateTransitionProofOutcome, StateTransitionProofResult,
    StateValue,
};
use dpp::state_transition::split_form::RawStateTransition;
use dpp::state_transition::StateTransition;
use dpp::tokens::calculate_token_id;
use dpp::version::{FeatureVersionBounds, PlatformVersion, LATEST_VERSION};
use drive::drive::tokens::paths::TOKEN_BALANCES_KEY;
use drive::drive::{Drive, RootTree};
use drive::grovedb::operations::proof::{GroveDBProof, GroveDBProofV1, LayerProof, ProofBytes};
use drive::grovedb::{
    Element, GroveDb, MerkProofNode, MerkProofOp, PathQuery, Query, TreeFeatureType,
};
use drive::grovedb_query::proofs::encode_into;
use grovedb_merk::tree::hash::{combine_hash, value_hash};
use platform_serialization::PLATFORM_BINCODE_CONFIG;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tenderdash_abci::proto::types::{
    BlockId, CanonicalVote, PartSetHeader, SignedMsgType, StateId,
};
use tenderdash_abci::signatures::{Hashable, Signable};

const OWNER: Identifier = Identifier::new([11; 32]);
const CONTRACT_ID: Identifier = Identifier::new([22; 32]);
const RECIPIENT_A: Identifier = Identifier::new([33; 32]);
const RECIPIENT_B: Identifier = Identifier::new([44; 32]);
const OWNER_BALANCE: u64 = 500_000;
const RECIPIENT_A_BALANCE: u64 = 1_000;
const RECIPIENT_B_BALANCE: u64 = 2_500;

fn token_contract() -> (Arc<DataContract>, Identifier) {
    let mut token_config = TokenConfigurationV0::default_most_restrictive();
    token_config.keeps_history = TokenKeepsHistoryRules::V0(TokenKeepsHistoryRulesV0 {
        keeps_transfer_history: false,
        keeps_freezing_history: false,
        keeps_minting_history: false,
        keeps_burning_history: false,
        keeps_direct_pricing_history: false,
        keeps_direct_purchase_history: false,
    });
    let mut tokens = BTreeMap::new();
    tokens.insert(0, TokenConfiguration::V0(token_config));
    let contract = DataContract::V1(DataContractV1 {
        id: CONTRACT_ID,
        version: 1,
        owner_id: OWNER,
        document_types: BTreeMap::new(),
        config: DataContractConfig::default_for_version(PlatformVersion::latest())
            .expect("default contract config"),
        schema_defs: None,
        created_at: None,
        updated_at: None,
        created_at_block_height: None,
        updated_at_block_height: None,
        created_at_epoch: None,
        updated_at_epoch: None,
        groups: BTreeMap::new(),
        tokens,
        keywords: Vec::new(),
        description: None,
    });
    let token_id = Identifier::from(calculate_token_id(&CONTRACT_ID.to_buffer(), 0));
    (Arc::new(contract), token_id)
}

fn mint_item(
    token_id: Identifier,
    recipient: Identifier,
    nonce: u64,
    amount: u64,
) -> BatchedTransition {
    BatchedTransition::Token(TokenTransition::Mint(TokenMintTransition::V0(
        TokenMintTransitionV0 {
            base: TokenBaseTransition::V0(TokenBaseTransitionV0 {
                identity_contract_nonce: nonce,
                token_contract_position: 0,
                data_contract_id: CONTRACT_ID,
                token_id,
                using_group_info: None,
            }),
            issued_to_identity_id: Some(recipient),
            amount,
            public_note: None,
        },
    )))
}

fn multi_item_batch(token_id: Identifier) -> StateTransition {
    StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: OWNER,
        transitions: vec![
            mint_item(token_id, RECIPIENT_A, 1, RECIPIENT_A_BALANCE),
            mint_item(token_id, RECIPIENT_B, 2, RECIPIENT_B_BALANCE),
        ],
        ..Default::default()
    }))
}

fn single_item_batch(token_id: Identifier) -> StateTransition {
    StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: OWNER,
        transitions: vec![mint_item(token_id, RECIPIENT_A, 1, RECIPIENT_A_BALANCE)],
        ..Default::default()
    }))
}

fn active_multi_item_version() -> PlatformVersion {
    let mut version = PlatformVersion::latest().clone();
    version.system_limits.max_transitions_in_documents_batch = 10;
    version
}

fn encode_ops(ops: &[MerkProofOp]) -> ProofBytes {
    let mut bytes = Vec::new();
    encode_into(ops.iter(), &mut bytes);
    ProofBytes::Merk(bytes)
}

/// Compute the exact parent `KVValueHashFeatureType` commitment hash
/// (`combine_hash(value_hash(parent_value), child_root_hash)`) using typed
/// verify-only GroveDB and Merk hashing helpers.
fn parent_commitment_hash(
    parent_value: &[u8],
    child_layer: LayerProof,
    child_path: Vec<Vec<u8>>,
    leaf_key: Vec<u8>,
    version: &PlatformVersion,
) -> [u8; 32] {
    let child_proof = GroveDBProof::V1(GroveDBProofV1 {
        root_layer: child_layer,
    });
    let bytes =
        bincode::encode_to_vec(child_proof, PLATFORM_BINCODE_CONFIG).expect("encode child proof");
    let pq = PathQuery::new_unsized(child_path, Query::new_single_key(leaf_key));
    let (child_root, _) = GroveDb::verify_query_raw(&bytes, &pq, &version.drive.grove_version)
        .expect("child layer proof must verify");
    let parent_val_hash = value_hash(parent_value).unwrap();
    combine_hash(&parent_val_hash, &child_root).unwrap()
}

enum SecondRecipient {
    Absent,
    Revealed,
    // A single-item proof can leave the right child of RECIPIENT_A opaque.
    Pruned,
}

/// Prove the owner's balance and one or both recipients under the same token.
fn build_grovedb_proof(
    token_id: Identifier,
    second: SecondRecipient,
    version: &PlatformVersion,
) -> Vec<u8> {
    let grove = &version.drive.grove_version;
    let serialize = |el: Element| el.serialize(grove).expect("serialize element");

    let balances_layer = LayerProof {
        merk_proof: encode_ops(&[MerkProofOp::Push(MerkProofNode::KV(
            OWNER.to_vec(),
            serialize(Element::new_sum_item(OWNER_BALANCE as i64)),
        ))]),
        lower_layers: BTreeMap::new(),
    };
    let balances_tree_val = serialize(Element::SumTree(
        Some(OWNER.to_vec()),
        OWNER_BALANCE as i64,
        None,
    ));
    let balances_commitment = parent_commitment_hash(
        &balances_tree_val,
        balances_layer.clone(),
        vec![],
        OWNER.to_vec(),
        version,
    );

    let mut ops = vec![MerkProofOp::Push(MerkProofNode::KV(
        RECIPIENT_A.to_vec(),
        serialize(Element::new_sum_item(RECIPIENT_A_BALANCE as i64)),
    ))];
    let both = RECIPIENT_A_BALANCE + RECIPIENT_B_BALANCE;
    let (root, sum) = match second {
        SecondRecipient::Absent => (RECIPIENT_A, RECIPIENT_A_BALANCE),
        SecondRecipient::Revealed => {
            ops.push(MerkProofOp::Push(MerkProofNode::KV(
                RECIPIENT_B.to_vec(),
                serialize(Element::new_sum_item(RECIPIENT_B_BALANCE as i64)),
            )));
            ops.push(MerkProofOp::Parent);
            (RECIPIENT_B, both)
        }
        SecondRecipient::Pruned => {
            ops.push(MerkProofOp::Push(MerkProofNode::Hash([0xab; 32])));
            ops.push(MerkProofOp::Child);
            (RECIPIENT_A, both)
        }
    };
    let token_id_layer = LayerProof {
        merk_proof: encode_ops(&ops),
        lower_layers: BTreeMap::new(),
    };
    let token_id_tree_val = serialize(Element::SumTree(Some(root.to_vec()), sum as i64, None));
    let token_id_commitment = parent_commitment_hash(
        &token_id_tree_val,
        token_id_layer.clone(),
        vec![],
        RECIPIENT_A.to_vec(),
        version,
    );

    let mut token_balances_lower = BTreeMap::new();
    token_balances_lower.insert(token_id.to_vec(), token_id_layer);
    let token_balances_layer = LayerProof {
        merk_proof: encode_ops(&[MerkProofOp::Push(MerkProofNode::KVValueHashFeatureType(
            token_id.to_vec(),
            token_id_tree_val,
            token_id_commitment,
            TreeFeatureType::BigSummedMerkNode(i128::from(sum)),
        ))]),
        lower_layers: token_balances_lower,
    };
    let token_balances_tree_val = serialize(Element::BigSumTree(
        Some(token_id.to_vec()),
        i128::from(sum),
        None,
    ));
    let token_balances_commitment = parent_commitment_hash(
        &token_balances_tree_val,
        token_balances_layer.clone(),
        vec![token_id.to_vec()],
        RECIPIENT_A.to_vec(),
        version,
    );

    let mut tokens_lower = BTreeMap::new();
    tokens_lower.insert(vec![TOKEN_BALANCES_KEY], token_balances_layer);
    let tokens_layer = LayerProof {
        merk_proof: encode_ops(&[MerkProofOp::Push(MerkProofNode::KVValueHashFeatureType(
            vec![TOKEN_BALANCES_KEY],
            token_balances_tree_val,
            token_balances_commitment,
            TreeFeatureType::BasicMerkNode,
        ))]),
        lower_layers: tokens_lower,
    };
    let tokens_tree_val = serialize(Element::Tree(Some(vec![TOKEN_BALANCES_KEY]), None));
    let tokens_commitment = parent_commitment_hash(
        &tokens_tree_val,
        tokens_layer.clone(),
        vec![vec![TOKEN_BALANCES_KEY], token_id.to_vec()],
        RECIPIENT_A.to_vec(),
        version,
    );

    // RootTree::Tokens (16) < RootTree::Balances (96)
    let mut root_lower = BTreeMap::new();
    root_lower.insert(vec![RootTree::Tokens as u8], tokens_layer);
    root_lower.insert(vec![RootTree::Balances as u8], balances_layer);
    let root_layer = LayerProof {
        merk_proof: encode_ops(&[
            MerkProofOp::Push(MerkProofNode::KVValueHashFeatureType(
                vec![RootTree::Tokens as u8],
                tokens_tree_val,
                tokens_commitment,
                TreeFeatureType::BasicMerkNode,
            )),
            MerkProofOp::Push(MerkProofNode::KVValueHashFeatureType(
                vec![RootTree::Balances as u8],
                balances_tree_val,
                balances_commitment,
                TreeFeatureType::BasicMerkNode,
            )),
            MerkProofOp::Parent,
        ]),
        lower_layers: root_lower,
    };

    let proof = GroveDBProof::V1(GroveDBProofV1 { root_layer });
    bincode::encode_to_vec(proof, PLATFORM_BINCODE_CONFIG).expect("encode GroveDBProofV1")
}

fn test_quorum_key() -> (bls::SecretKey, [u8; 48]) {
    let key = bls::SecretKey::from_be_bytes(&[7u8; 32]).expect("valid BLS secret key");
    let pubkey = key.public_key().to_bytes();
    (key, pubkey)
}

fn test_metadata(protocol_version: u32) -> ResponseMetadata {
    ResponseMetadata {
        height: 42,
        core_chain_locked_height: 10,
        epoch: 0,
        time_ms: 1_700_000_000_000,
        protocol_version,
        chain_id: "dash-testnet-test".to_owned(),
    }
}

fn sign_proof(
    key: &bls::SecretKey,
    metadata: &ResponseMetadata,
    grovedb_proof: Vec<u8>,
    root_hash: [u8; 32],
) -> Proof {
    let mut proof = Proof {
        grovedb_proof,
        quorum_hash: vec![5; 32],
        signature: vec![],
        round: 1,
        block_id_hash: vec![6; 32],
        quorum_type: 106,
    };
    let state_id = StateId {
        app_version: metadata.protocol_version as u64,
        core_chain_locked_height: metadata.core_chain_locked_height,
        time: metadata.time_ms,
        app_hash: root_hash.to_vec(),
        height: metadata.height,
    };
    let vote = CanonicalVote {
        r#type: SignedMsgType::Precommit.into(),
        block_id: proof.block_id_hash.clone(),
        chain_id: metadata.chain_id.clone(),
        height: metadata.height as i64,
        round: proof.round as i64,
        state_id: state_id
            .calculate_msg_hash(
                &metadata.chain_id,
                metadata.height as i64,
                proof.round as i32,
            )
            .expect("hash state id"),
    };
    let digest = vote
        .calculate_sign_hash(
            &metadata.chain_id,
            proof.quorum_type as u8,
            &[5; 32],
            metadata.height as i64,
            proof.round as i32,
        )
        .expect("hash vote");
    proof.signature = key.sign(&digest).expect("sign vote").to_bytes().to_vec();
    proof
}

struct TestProvider {
    contract: Arc<DataContract>,
    quorum_pubkey: [u8; 48],
    contract_lookups: AtomicUsize,
}

impl TestProvider {
    fn new(contract: Arc<DataContract>, quorum_pubkey: [u8; 48]) -> Self {
        Self {
            contract,
            quorum_pubkey,
            contract_lookups: AtomicUsize::new(0),
        }
    }
}

impl ContextProvider for TestProvider {
    fn get_data_contract(
        &self,
        id: &Identifier,
        _platform_version: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        self.contract_lookups.fetch_add(1, Ordering::SeqCst);
        Ok((*id == CONTRACT_ID).then(|| self.contract.clone()))
    }

    fn get_token_configuration(
        &self,
        _token_id: &Identifier,
    ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
        Ok(None)
    }

    fn get_quorum_public_key(
        &self,
        _quorum_type: u32,
        _quorum_hash: [u8; 32],
        _core_chain_locked_height: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        Ok(self.quorum_pubkey)
    }

    fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
        Ok(1)
    }
}

struct UnreachableProvider;

impl ContextProvider for UnreachableProvider {
    fn get_data_contract(
        &self,
        _id: &Identifier,
        _platform_version: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        panic!("context provider must not be reached")
    }

    fn get_token_configuration(
        &self,
        _token_id: &Identifier,
    ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
        panic!("context provider must not be reached")
    }

    fn get_quorum_public_key(
        &self,
        _quorum_type: u32,
        _quorum_hash: [u8; 32],
        _core_chain_locked_height: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        panic!("context provider must not be reached")
    }

    fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
        panic!("context provider must not be reached")
    }
}

#[test]
fn should_refuse_a_multi_item_proof_from_an_unknown_producer_version() {
    let (_contract, token_id) = token_contract();
    let multi = multi_item_batch(token_id);
    let multi_request = BroadcastStateTransitionRequest {
        witness: Vec::new(),
        state_transition: multi.serialize_to_bytes().expect("serialize multi batch"),
    };

    // Unknown newer producer version (LATEST_VERSION + 1) and version 0 must be
    // refused BEFORE any fallback to `PlatformVersion::latest()` and BEFORE any
    // proof root read or context provider lookup, for both V1 and V0 responses.
    for unknown_version in [LATEST_VERSION + 1, 0, u32::MAX] {
        let v1_response = WaitForStateTransitionResultResponse {
            version: Some(Version::V1(WaitForStateTransitionResultResponseV1 {
                transaction_receipt: None,
                result: Some(V1Result::Proof(Proof::default())),
                metadata: Some(test_metadata(unknown_version)),
                state_before_block: None,
            })),
        };
        let err = StateTransitionProofOutcome::maybe_from_proof_with_metadata(
            multi_request.clone(),
            v1_response,
            Network::Regtest,
            PlatformVersion::latest(),
            &UnreachableProvider,
        )
        .expect_err("multi-item V1 proof with unknown producer version must fail");
        assert!(
            matches!(&err, Error::ResponseDecodeError { error } if error.contains("protocol version")),
            "expected ResponseDecodeError naming protocol version for {unknown_version}, got {err:?}"
        );

        let v0_response = WaitForStateTransitionResultResponse {
            version: Some(Version::V0(WaitForStateTransitionResultResponseV0 {
                result: Some(V0Result::Proof(Proof::default())),
                metadata: Some(test_metadata(unknown_version)),
                state_before_block: None,
                transaction_receipt: None,
            })),
        };
        let err = StateTransitionProofOutcome::maybe_from_proof_with_metadata(
            multi_request.clone(),
            v0_response,
            Network::Regtest,
            PlatformVersion::latest(),
            &UnreachableProvider,
        )
        .expect_err("multi-item V0 proof with unknown producer version must fail");
        assert!(
            matches!(&err, Error::ResponseDecodeError { error } if error.contains("protocol version")),
            "expected ResponseDecodeError naming protocol version for {unknown_version}, got {err:?}"
        );
    }

    // Single-item proofs keep the existing newest-tables fallback for producer
    // versions newer than `LATEST_VERSION` (both V0 and V1 `Proof`).
    let single = single_item_batch(token_id);
    let single_request = BroadcastStateTransitionRequest {
        witness: Vec::new(),
        state_transition: single.serialize_to_bytes().expect("serialize single batch"),
    };
    for response in [
        WaitForStateTransitionResultResponse {
            version: Some(Version::V0(WaitForStateTransitionResultResponseV0 {
                result: Some(V0Result::Proof(Proof::default())),
                metadata: Some(test_metadata(LATEST_VERSION + 1)),
                state_before_block: None,
                transaction_receipt: None,
            })),
        },
        WaitForStateTransitionResultResponse {
            version: Some(Version::V1(WaitForStateTransitionResultResponseV1 {
                transaction_receipt: None,
                result: Some(V1Result::Proof(Proof::default())),
                metadata: Some(test_metadata(LATEST_VERSION + 1)),
                state_before_block: None,
            })),
        },
    ] {
        let err = StateTransitionProofOutcome::maybe_from_proof_with_metadata(
            single_request.clone(),
            response,
            Network::Regtest,
            PlatformVersion::latest(),
            &UnreachableProvider,
        )
        .expect_err("empty proof bytes still fail envelope decoding after fallback");
        assert!(
            !matches!(&err, Error::ResponseDecodeError { error } if error.contains("protocol version")),
            "single-item proof should fall back to latest tables instead of rejecting producer version, got {err:?}"
        );
    }
}

#[test]
fn should_verify_a_signed_multi_item_batch_proof_round_trip() {
    let (contract, token_id) = token_contract();
    let version = active_multi_item_version();
    let batch = multi_item_batch(token_id);
    let grovedb_proof = build_grovedb_proof(token_id, SecondRecipient::Revealed, &version);

    // Compute the authenticated root from Drive's preliminary root check (same
    // root the full verifier reconstructs).
    let root_hash = Drive::verify_state_transition_proof_root_before_contract_build(
        &batch,
        &grovedb_proof,
        &version,
        &version,
    )
    .expect("preliminary root check")
    .expect("merged batch returns a preliminary root");

    let (secret_key, pubkey) = test_quorum_key();
    let metadata = test_metadata(version.protocol_version);
    let signed_proof = sign_proof(&secret_key, &metadata, grovedb_proof, root_hash);
    let provider = TestProvider::new(contract, pubkey);

    let v1_response = WaitForStateTransitionResultResponse {
        version: Some(Version::V1(WaitForStateTransitionResultResponseV1 {
            transaction_receipt: None,
            result: Some(V1Result::Proof(signed_proof)),
            metadata: Some(metadata.clone()),
            state_before_block: None,
        })),
    };

    let (outcome, returned_metadata, _returned_proof) =
        verify_state_transition_proof_outcome_for_query_version(
            &batch,
            &v1_response,
            Network::Regtest,
            &provider,
            &version,
            &version,
        )
        .expect("signed multi-item batch proof in V1 Proof should verify");

    assert_eq!(returned_metadata.height, metadata.height);
    assert!(
        !outcome.is_execution_proved(),
        "multi-item batch outcome must be AffectedState"
    );
    let StateTransitionProofResult::VerifiedBatchFinalState(final_state) = outcome.result() else {
        panic!(
            "expected VerifiedBatchFinalState, got {:?}",
            outcome.result()
        );
    };
    assert_eq!(final_state.items.len(), 2);
    assert_eq!(final_state.items[0].item_index, 0);
    assert_eq!(final_state.items[0].kind, BatchItemKind::TokenMint);
    assert_eq!(
        final_state.items[0].entries[0].key,
        StateKey::TokenBalance {
            token_id,
            identity_id: RECIPIENT_A,
        }
    );
    assert_eq!(
        final_state.items[0].entries[0].state,
        EntryState::Value(StateValue::TokenAmount(RECIPIENT_A_BALANCE))
    );
    assert_eq!(final_state.items[1].item_index, 1);
    assert_eq!(final_state.items[1].kind, BatchItemKind::TokenMint);
    assert_eq!(
        final_state.items[1].entries[0].key,
        StateKey::TokenBalance {
            token_id,
            identity_id: RECIPIENT_B,
        }
    );
    assert_eq!(
        final_state.items[1].entries[0].state,
        EntryState::Value(StateValue::TokenAmount(RECIPIENT_B_BALANCE))
    );
    assert_eq!(outcome.owner_balance(), Some(OWNER_BALANCE));
    assert!(final_state.batch_entries.is_empty());
}

fn single_item_proof(token_id: Identifier, version: &PlatformVersion) -> (Vec<u8>, [u8; 32]) {
    let grovedb_proof = build_grovedb_proof(token_id, SecondRecipient::Absent, version);

    let (root_hash, balance) = Drive::verify_token_balance_for_identity_id(
        &grovedb_proof,
        token_id.into_buffer(),
        RECIPIENT_A.into_buffer(),
        true,
        version,
    )
    .expect("single-item token balance proof must verify");
    assert_eq!(balance, Some(RECIPIENT_A_BALANCE));

    (grovedb_proof, root_hash)
}

/// Drive returns the same precommit signature as the block proof, with the
/// canonical block ID hash and the metadata needed to reconstruct the state ID.
fn signed_snapshot(
    block: &TenderdashBlockProof,
    grovedb_proof: Vec<u8>,
) -> (Proof, ResponseMetadata) {
    let (header, id) = proof_parts(block).unwrap();
    let metadata = ResponseMetadata {
        height: header.height,
        time_ms: header_time_ms(header).unwrap(),
        core_chain_locked_height: header.core_chain_locked_height,
        chain_id: header.chain_id.clone(),
        protocol_version: header.app_version as u32,
        epoch: 0,
    };
    let block_id_hash = BlockId {
        hash: id.hash.clone(),
        part_set_header: Some(PartSetHeader {
            total: id.part_set_total,
            hash: id.part_set_hash.clone(),
        }),
        state_id: id.state_id.clone(),
    }
    .calculate_msg_hash(&header.chain_id, header.height as i64, block.round as i32)
    .unwrap();
    let proof = Proof {
        grovedb_proof,
        block_id_hash,
        quorum_hash: block.quorum_hash.clone(),
        quorum_type: block.quorum_type,
        round: block.round,
        signature: block.signature.clone(),
    };
    (proof, metadata)
}

fn execution_receipt(
    transaction: Vec<u8>,
    root: [u8; 32],
) -> (TransactionReceipt, TenderdashBlockProof) {
    let transactions = [(transaction, 0, vec![], 456)];
    let mut header = header_of(42, &transactions);
    header.app_hash = root.to_vec();
    let mut answer = owner_answer_of(header, &transactions, &[0]);
    let execution = answer.proof.unwrap();
    let tx = answer.transactions.pop().unwrap();
    let receipt = TransactionReceipt {
        code: tx.code,
        result_data: tx.result_data,
        gas_used: tx.gas_used,
        transaction_proof: tx.proof,
        block_proof: Some(execution.clone()),
    };
    (receipt, execution)
}

fn assert_split_wait_proof(
    verify: impl Fn(
        BroadcastStateTransitionRequest,
        WaitForStateTransitionResultResponse,
        &TestProvider,
        &PlatformVersion,
    ) -> Result<StateTransitionProofOutcome, Error>,
) {
    let mut version = PlatformVersion::latest().clone();
    version.consensus.segregated_witness_active = true;
    let serialization = &mut version.dpp.state_transition_serialization_versions;
    serialization.split_form = Some(FeatureVersionBounds {
        min_version: 0,
        max_version: 0,
        default_current_version: 0,
    });
    let (contract, token_id) = token_contract();
    let provider = TestProvider::new(contract, quorum_public_key(QUORUM_HASH));
    let request_for = |signature_byte| {
        let mut batch = single_item_batch(token_id);
        batch.set_signature(vec![signature_byte; 65].into());
        let raw = RawStateTransition::split(&batch, None, &version).unwrap();
        BroadcastStateTransitionRequest {
            state_transition: raw.transaction,
            witness: raw.witness.unwrap_or_default(),
        }
    };
    let request = request_for(7);
    let (grovedb_proof, root) = single_item_proof(token_id, &version);
    let (receipt, execution) = execution_receipt(request.state_transition.clone(), root);
    let (proof, metadata) = signed_snapshot(&execution, grovedb_proof);
    let response: WaitForStateTransitionResultResponse = WaitForStateTransitionResultResponseV1 {
        transaction_receipt: Some(receipt),
        result: Some(V1Result::Proof(proof)),
        metadata: Some(metadata),
        state_before_block: None,
    }
    .into();

    let outcome = verify(request.clone(), response.clone(), &provider, &version).unwrap();
    assert_eq!(
        outcome.result(),
        &StateTransitionProofResult::VerifiedTokenBalance(RECIPIENT_A, RECIPIENT_A_BALANCE)
    );
    assert_eq!(outcome.owner_balance(), Some(OWNER_BALANCE));

    // The same batch with a different witness has a different committed hash.
    assert!(matches!(
        verify(request_for(8), response.clone(), &provider, &version),
        Err(Error::InvalidBlockProof(
            BlockProofError::TransactionNotInBlock { .. }
        ))
    ));
    version.consensus.segregated_witness_active = false;
    assert!(matches!(
        verify(request, response, &provider, &version),
        Err(Error::ProtocolError { .. })
    ));
}

#[test]
fn should_verify_a_split_wait_proof_from_a_broadcast_request() {
    assert_split_wait_proof(|request, response, provider, version| {
        StateTransitionProofOutcome::maybe_from_proof_with_metadata(
            request,
            response,
            Network::Regtest,
            version,
            provider,
        )
        .map(|(outcome, _, _)| outcome.unwrap())
    });
}

#[test]
fn should_verify_a_split_wait_proof_around_the_block() {
    assert_split_wait_proof(|request, response, provider, version| {
        verify_state_transition_result_around_block(
            request,
            response,
            Network::Regtest,
            provider,
            version,
        )
        .map(|around| around.outcome)
    });
}

#[test]
fn should_verify_a_receipt_with_state_at_execution_or_a_later_height() {
    let version = PlatformVersion::latest();
    let (contract, token_id) = token_contract();
    let provider = TestProvider::new(contract, quorum_public_key(QUORUM_HASH));
    let request = BroadcastStateTransitionRequest {
        state_transition: single_item_batch(token_id).serialize_to_bytes().unwrap(),
        witness: Vec::new(),
    };
    let (grovedb_proof, root) = single_item_proof(token_id, version);
    let (receipt, execution) = execution_receipt(request.state_transition.clone(), root);

    // A later block leaves both proved balances unchanged.
    let mut later = header_of(43, &[]);
    later.last_block_id = execution.block_id.clone();
    later.app_hash = root.to_vec();
    for snapshot in [execution, signed_proof(later)] {
        let (proof, metadata) = signed_snapshot(&snapshot, grovedb_proof.clone());
        let response: WaitForStateTransitionResultResponse =
            WaitForStateTransitionResultResponseV1 {
                transaction_receipt: Some(receipt.clone()),
                result: Some(V1Result::Proof(proof)),
                metadata: Some(metadata.clone()),
                state_before_block: None,
            }
            .into();

        let (outcome, returned_metadata, _) =
            StateTransitionProofOutcome::maybe_from_proof_with_metadata(
                request.clone(),
                response.clone(),
                Network::Regtest,
                version,
                &provider,
            )
            .unwrap();
        let around = verify_state_transition_result_around_block(
            request.clone(),
            response,
            Network::Regtest,
            &provider,
            version,
        )
        .unwrap();
        assert_eq!(returned_metadata.height, metadata.height);
        assert_eq!(around.metadata.height, metadata.height);
        for verified in [outcome.unwrap(), around.outcome] {
            assert_eq!(
                verified.result(),
                &StateTransitionProofResult::VerifiedTokenBalance(RECIPIENT_A, RECIPIENT_A_BALANCE)
            );
            assert_eq!(verified.owner_balance(), Some(OWNER_BALANCE));
        }
    }
}

#[test]
fn should_verify_a_signed_single_item_batch_proof_in_v1_proof() {
    let (contract, token_id) = token_contract();
    let version = PlatformVersion::latest();
    let single = single_item_batch(token_id);
    let (grovedb_proof, root_hash) = single_item_proof(token_id, version);

    let (secret_key, pubkey) = test_quorum_key();
    let metadata = test_metadata(version.protocol_version);
    let signed_proof = sign_proof(&secret_key, &metadata, grovedb_proof, root_hash);
    let provider = TestProvider::new(contract, pubkey);

    let request = BroadcastStateTransitionRequest {
        witness: Vec::new(),
        state_transition: single.serialize_to_bytes().expect("serialize single batch"),
    };
    let v1_response = WaitForStateTransitionResultResponse {
        version: Some(Version::V1(WaitForStateTransitionResultResponseV1 {
            transaction_receipt: None,
            result: Some(V1Result::Proof(signed_proof)),
            metadata: Some(metadata.clone()),
            state_before_block: None,
        })),
    };

    let (maybe_outcome, returned_metadata, _returned_proof) =
        StateTransitionProofOutcome::maybe_from_proof_with_metadata(
            request.clone(),
            v1_response.clone(),
            Network::Regtest,
            version,
            &provider,
        )
        .expect("single-item V1 Proof should verify via FromProof");
    let outcome = maybe_outcome.expect("outcome present");
    assert_eq!(returned_metadata.height, metadata.height);
    assert_eq!(
        outcome.result(),
        &StateTransitionProofResult::VerifiedTokenBalance(RECIPIENT_A, RECIPIENT_A_BALANCE)
    );
    assert_eq!(outcome.owner_balance(), Some(OWNER_BALANCE));

    // Neither entry point may accept a valid state proof beside a malformed receipt.
    let mut malformed = v1_response.clone();
    let Some(Version::V1(wait)) = &mut malformed.version else {
        unreachable!()
    };
    wait.transaction_receipt = Some(Default::default());
    assert!(matches!(
        StateTransitionProofOutcome::maybe_from_proof_with_metadata(
            request.clone(),
            malformed.clone(),
            Network::Regtest,
            version,
            &provider,
        ),
        Err(Error::InvalidBlockProof(_))
    ));
    assert!(matches!(
        verify_state_transition_result_around_block(
            request.clone(),
            malformed,
            Network::Regtest,
            &provider,
            version
        ),
        Err(Error::InvalidBlockProof(_))
    ));

    let around_block = verify_state_transition_result_around_block(
        request,
        v1_response,
        Network::Regtest,
        &provider,
        version,
    )
    .expect("single-item V1 Proof should verify via around-block");
    assert_eq!(around_block.metadata.height, metadata.height);
    assert_eq!(
        around_block.outcome.result(),
        &StateTransitionProofResult::VerifiedTokenBalance(RECIPIENT_A, RECIPIENT_A_BALANCE)
    );
    assert!(matches!(
        around_block.state_before_block,
        StateBeforeBlockVerification::NotInResponse
    ));
}

#[test]
fn should_reject_tampered_root_v0_multi_item_and_state_before_block() {
    let (contract, token_id) = token_contract();
    let version = active_multi_item_version();
    let batch = multi_item_batch(token_id);
    let grovedb_proof = build_grovedb_proof(token_id, SecondRecipient::Revealed, &version);

    let root_hash = Drive::verify_state_transition_proof_root_before_contract_build(
        &batch,
        &grovedb_proof,
        &version,
        &version,
    )
    .expect("preliminary root check")
    .expect("merged batch returns a preliminary root");

    let (secret_key, pubkey) = test_quorum_key();
    let metadata = test_metadata(version.protocol_version);

    // 1. Tampered root (signature binds a different root): rejected at the
    // preliminary root signature check BEFORE any contract lookup occurs.
    let mut wrong_root = root_hash;
    wrong_root[0] ^= 0xff;
    let tampered_proof = sign_proof(&secret_key, &metadata, grovedb_proof.clone(), wrong_root);
    let tampered_response = WaitForStateTransitionResultResponse {
        version: Some(Version::V1(WaitForStateTransitionResultResponseV1 {
            transaction_receipt: None,
            result: Some(V1Result::Proof(tampered_proof)),
            metadata: Some(metadata.clone()),
            state_before_block: None,
        })),
    };
    let provider = TestProvider::new(contract.clone(), pubkey);
    let err = verify_state_transition_proof_outcome_for_query_version(
        &batch,
        &tampered_response,
        Network::Regtest,
        &provider,
        &version,
        &version,
    )
    .expect_err("tampered root must fail signature check");
    assert!(
        matches!(err, Error::InvalidSignature { .. }),
        "expected InvalidSignature, got {err:?}"
    );
    assert_eq!(
        provider.contract_lookups.load(Ordering::SeqCst),
        0,
        "contract lookup must not run before preliminary root signature verification"
    );

    // 2. V0 `Proof` carrying an active multi-item batch is rejected cleanly
    // before the signature check or provider lookup (V0 is single-item only).
    let valid_proof = sign_proof(&secret_key, &metadata, grovedb_proof, root_hash);
    let v0_multi_response = WaitForStateTransitionResultResponse {
        version: Some(Version::V0(WaitForStateTransitionResultResponseV0 {
            result: Some(V0Result::Proof(valid_proof.clone())),
            metadata: Some(metadata.clone()),
            state_before_block: None,
            transaction_receipt: None,
        })),
    };
    let err = verify_state_transition_proof_outcome_for_query_version(
        &batch,
        &v0_multi_response,
        Network::Regtest,
        &UnreachableProvider,
        &version,
        &version,
    )
    .expect_err("V0 proof for active multi-item batch must fail");
    assert!(
        matches!(&err, Error::ResponseDecodeError { error } if error.contains("v1")),
        "expected ResponseDecodeError requiring v1, got {err:?}"
    );

    // 3. A multi-item batch V1 `Proof` carrying `state_before_block` has its
    // prior-state metadata checked against the response's (chain ID and adjacent
    // height) before either proof is read, as for any other kind.
    let request = BroadcastStateTransitionRequest {
        witness: Vec::new(),
        state_transition: batch.serialize_to_bytes().expect("serialize batch"),
    };
    for (before_metadata, expected) in [
        (
            ResponseMetadata {
                height: metadata.height - 2,
                ..metadata.clone()
            },
            "not the block before block",
        ),
        (
            ResponseMetadata {
                height: metadata.height - 1,
                chain_id: "other-chain".to_owned(),
                ..metadata.clone()
            },
            "chain",
        ),
    ] {
        let response_with_before = WaitForStateTransitionResultResponse {
            version: Some(Version::V1(WaitForStateTransitionResultResponseV1 {
                transaction_receipt: None,
                result: Some(V1Result::Proof(valid_proof.clone())),
                metadata: Some(metadata.clone()),
                state_before_block: Some(StateBeforeBlockProto {
                    proof: Some(Proof::default()),
                    metadata: Some(before_metadata),
                }),
            })),
        };
        let err = verify_state_transition_result_around_block(
            request.clone(),
            response_with_before,
            Network::Regtest,
            &UnreachableProvider,
            PlatformVersion::latest(),
        )
        .expect_err("a state before the block of another block or chain must be refused");
        assert!(
            matches!(&err, Error::ResponseDecodeError { error } if error.contains(expected)),
            "expected a refusal naming {expected:?}, got {err:?}"
        );
    }

    // 4. Single-item V1 `Proof` with `state_before_block` validates prior-state
    // metadata against V1 response metadata (chain ID and adjacent height).
    let single = single_item_batch(token_id);
    let single_request = BroadcastStateTransitionRequest {
        witness: Vec::new(),
        state_transition: single.serialize_to_bytes().expect("serialize single"),
    };
    let mut wrong_chain_before = metadata.clone();
    wrong_chain_before.chain_id = "other-chain".to_owned();
    wrong_chain_before.height = metadata.height - 1;
    let v1_wrong_chain = WaitForStateTransitionResultResponse {
        version: Some(Version::V1(WaitForStateTransitionResultResponseV1 {
            transaction_receipt: None,
            result: Some(V1Result::Proof(Proof::default())),
            metadata: Some(metadata.clone()),
            state_before_block: Some(StateBeforeBlockProto {
                proof: Some(Proof::default()),
                metadata: Some(wrong_chain_before),
            }),
        })),
    };
    let err = verify_state_transition_result_around_block(
        single_request.clone(),
        v1_wrong_chain,
        Network::Regtest,
        &UnreachableProvider,
        PlatformVersion::latest(),
    )
    .expect_err("mismatched prior-state chain_id must fail V1 around-block check");
    assert!(
        matches!(&err, Error::ResponseDecodeError { error } if error.contains("chain")),
        "expected chain mismatch ResponseDecodeError, got {err:?}"
    );

    let mut non_adjacent_before = metadata.clone();
    non_adjacent_before.height = metadata.height - 2;
    let v1_non_adjacent = WaitForStateTransitionResultResponse {
        version: Some(Version::V1(WaitForStateTransitionResultResponseV1 {
            transaction_receipt: None,
            result: Some(V1Result::Proof(Proof::default())),
            metadata: Some(metadata),
            state_before_block: Some(StateBeforeBlockProto {
                proof: Some(Proof::default()),
                metadata: Some(non_adjacent_before),
            }),
        })),
    };
    let err = verify_state_transition_result_around_block(
        single_request,
        v1_non_adjacent,
        Network::Regtest,
        &UnreachableProvider,
        PlatformVersion::latest(),
    )
    .expect_err("non-adjacent prior-state height must fail V1 around-block check");
    assert!(
        matches!(&err, Error::ResponseDecodeError { error } if error.contains("not the block before block")),
        "expected height mismatch ResponseDecodeError, got {err:?}"
    );
}

/// The root a proof of the batch's keys verifies to, read from the owner's balance alone.
fn root_of(batch: &StateTransition, grovedb_proof: &[u8], version: &PlatformVersion) -> [u8; 32] {
    Drive::verify_state_transition_proof_root_before_contract_build(
        batch,
        grovedb_proof,
        version,
        version,
    )
    .expect("preliminary root check")
    .expect("merged batch returns a preliminary root")
}

/// The pair a node makes of a batch of two mints, each side signed for its own block: at the
/// block before, the second recipient holds no tokens; at the batch's block, both do.
struct Pair {
    batch: StateTransition,
    version: PlatformVersion,
    provider: TestProvider,
    secret_key: bls::SecretKey,
    token_id: Identifier,
    before: (Proof, ResponseMetadata),
    after: (Proof, ResponseMetadata),
}

fn pair() -> Pair {
    let (contract, token_id) = token_contract();
    let version = active_multi_item_version();
    let batch = multi_item_batch(token_id);
    let (secret_key, pubkey) = test_quorum_key();

    let after_metadata = test_metadata(version.protocol_version);
    let after_bytes = build_grovedb_proof(token_id, SecondRecipient::Revealed, &version);
    let after_root = root_of(&batch, &after_bytes, &version);
    let after = sign_proof(&secret_key, &after_metadata, after_bytes, after_root);

    let before_metadata = ResponseMetadata {
        height: after_metadata.height - 1,
        time_ms: after_metadata.time_ms - 3_000,
        ..after_metadata.clone()
    };
    let before_bytes = build_grovedb_proof(token_id, SecondRecipient::Absent, &version);
    let before_root = root_of(&batch, &before_bytes, &version);
    assert_ne!(before_root, after_root);
    let before = sign_proof(&secret_key, &before_metadata, before_bytes, before_root);

    Pair {
        batch,
        version,
        provider: TestProvider::new(contract, pubkey),
        secret_key,
        token_id,
        before: (before, before_metadata),
        after: (after, after_metadata),
    }
}

impl Pair {
    /// What a client makes of `before` as the state before the batch's block, with the
    /// producer's version already resolved to the one that takes several items.
    fn read_before(
        &self,
        before: (Proof, ResponseMetadata),
    ) -> Result<StateBeforeBlockVerification, Error> {
        verify_state_before_block_for_query_version(
            &self.batch,
            before.0,
            before.1,
            &self.after.1,
            Network::Regtest,
            &self.provider,
            &self.version,
            &self.version,
        )
    }

    /// The token balance each item's one key holds in a verified batch result, `None` for a
    /// key proved absent.
    fn balances(&self, result: &StateTransitionProofResult) -> Vec<(Identifier, Option<u64>)> {
        let StateTransitionProofResult::VerifiedBatchFinalState(state) = result else {
            panic!("expected VerifiedBatchFinalState, got {result:?}");
        };
        assert!(state.batch_entries.is_empty());
        state
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                assert_eq!(usize::from(item.item_index), index);
                assert_eq!(item.kind, BatchItemKind::TokenMint);
                let [entry] = item.entries.as_slice() else {
                    panic!("expected one key per mint, got {:?}", item.entries);
                };
                let StateKey::TokenBalance {
                    token_id,
                    identity_id,
                } = entry.key
                else {
                    panic!("expected a token balance, got {:?}", entry.key);
                };
                assert_eq!(token_id, self.token_id);
                let held = match &entry.state {
                    EntryState::Absent => None,
                    EntryState::Value(StateValue::TokenAmount(amount)) => Some(*amount),
                    state => panic!("expected a token amount or an absence, got {state:?}"),
                };
                (identity_id, held)
            })
            .collect()
    }
}

#[test]
fn should_verify_the_state_before_and_after_the_block_of_a_multi_item_batch() {
    let pair = pair();
    let response = WaitForStateTransitionResultResponse {
        version: Some(Version::V1(WaitForStateTransitionResultResponseV1 {
            transaction_receipt: None,
            result: Some(V1Result::Proof(pair.after.0.clone())),
            metadata: Some(pair.after.1.clone()),
            state_before_block: Some(StateBeforeBlockProto {
                proof: Some(pair.before.0.clone()),
                metadata: Some(pair.before.1.clone()),
            }),
        })),
    };

    // The response's own proof is read with the state before its block beside it
    let (outcome, metadata, _) = verify_state_transition_proof_outcome_for_query_version(
        &pair.batch,
        &response,
        Network::Regtest,
        &pair.provider,
        &pair.version,
        &pair.version,
    )
    .expect("the proof of a multi-item batch beside a state before its block should verify");
    assert_eq!(metadata.height, pair.after.1.height);
    assert_eq!(outcome.owner_balance(), Some(OWNER_BALANCE));
    assert_eq!(
        pair.balances(outcome.result()),
        vec![
            (RECIPIENT_A, Some(RECIPIENT_A_BALANCE)),
            (RECIPIENT_B, Some(RECIPIENT_B_BALANCE)),
        ]
    );

    // The state before it: the same keys in the same shape, of the block before
    let StateBeforeBlockVerification::Verified(before) = pair
        .read_before(pair.before.clone())
        .expect("the state before the block should verify")
    else {
        panic!("expected the state before the block to be read");
    };
    assert_eq!(before.metadata.height, pair.after.1.height - 1);
    assert_eq!(before.owner_balance, Some(OWNER_BALANCE));
    assert_eq!(
        pair.balances(&before.state),
        vec![
            (RECIPIENT_A, Some(RECIPIENT_A_BALANCE)),
            (RECIPIENT_B, None)
        ]
    );

    // The public entry point resolves the producer's version from the signed metadata, and
    // the newest protocol version takes one item per batch, so it cannot read this pair yet:
    // it refuses the batch at the response's own proof. When a protocol version opens the
    // cap, this is the assertion to turn into a read of both sides through that entry point.
    let request = BroadcastStateTransitionRequest {
        witness: Vec::new(),
        state_transition: pair
            .batch
            .serialize_to_bytes()
            .expect("serialize the batch"),
    };
    let refused = verify_state_transition_result_around_block(
        request,
        response,
        Network::Regtest,
        &pair.provider,
        PlatformVersion::latest(),
    )
    .expect_err("the newest protocol version proves no batch of several items");
    assert!(
        matches!(&refused, Error::DriveError { error } if error.contains("merged batch proof is not active")),
        "expected the batch to be refused as one no node proves, got {refused:?}"
    );
}

#[test]
fn should_refuse_a_state_before_a_multi_item_batch_its_block_did_not_sign_or_of_other_keys() {
    let pair = pair();
    let (before_proof, before_metadata) = pair.before.clone();

    // The proof of the state after the block in place of the one before it, under the
    // signature of the block before: that block signed another root
    let mut swapped = before_proof.clone();
    swapped.grovedb_proof = pair.after.0.grovedb_proof.clone();
    let error = pair
        .read_before((swapped, before_metadata.clone()))
        .expect_err("a proof the block before did not sign must be refused");
    assert!(
        matches!(error, Error::InvalidSignature { .. }),
        "expected InvalidSignature, got {error:?}"
    );

    // The genuine proof, said to be of another height than the one its block signed
    let error = pair
        .read_before((
            before_proof.clone(),
            ResponseMetadata {
                height: before_metadata.height - 1,
                ..before_metadata.clone()
            },
        ))
        .expect_err("a proof signed for another height must be refused");
    assert!(
        matches!(error, Error::InvalidSignature { .. }),
        "expected InvalidSignature, got {error:?}"
    );

    // A proof of the first item's key alone, genuinely signed: the tree holds more than that
    // key and the proof leaves the rest opaque, so it says nothing of the second item's key
    let of_one_item = build_grovedb_proof(pair.token_id, SecondRecipient::Pruned, &pair.version);
    let (root, balance) = Drive::verify_token_balance_for_identity_id(
        &of_one_item,
        pair.token_id.into_buffer(),
        RECIPIENT_A.into_buffer(),
        true,
        &pair.version,
    )
    .expect("the proof verifies as one of a single key");
    assert_eq!(balance, Some(RECIPIENT_A_BALANCE));
    let signed = sign_proof(&pair.secret_key, &before_metadata, of_one_item, root);
    let lookups = pair.provider.contract_lookups.load(Ordering::SeqCst);
    let error = pair
        .read_before((signed, before_metadata))
        .expect_err("a proof of other keys than the batch's must be refused");
    assert!(
        matches!(error, Error::GroveDBError { .. }),
        "expected GroveDBError, got {error:?}"
    );
    // The batch's contract was looked up to list its keys, and nothing else was
    assert_eq!(
        pair.provider.contract_lookups.load(Ordering::SeqCst),
        lookups + 1
    );
}

#[test]
fn should_not_read_the_state_before_a_multi_item_batch_from_a_node_that_proves_none() {
    let pair = pair();
    // The network's version takes one item per batch, and protocol version 15 proves no state
    // before a block: a node at either makes no proof of the state before such a batch, so
    // nothing of one said to come from it is read, and no contract or quorum is looked up
    for producer in [
        PlatformVersion::latest(),
        PlatformVersion::get(15).expect("protocol version 15 exists"),
    ] {
        let verification = verify_state_before_block_for_query_version(
            &pair.batch,
            pair.before.0.clone(),
            pair.before.1.clone(),
            &pair.after.1,
            Network::Regtest,
            &UnreachableProvider,
            producer,
            &pair.version,
        )
        .expect("expected an answer without verifying a proof");
        assert!(
            matches!(verification, StateBeforeBlockVerification::NotReadable),
            "producer at protocol version {}: {verification:?}",
            producer.protocol_version
        );
    }
}

#[test]
fn should_fail_strictly_when_a_node_returns_the_other_layout() {
    let (contract, token_id) = token_contract();
    let active = active_multi_item_version();
    let latest = PlatformVersion::latest();
    let (secret_key, pubkey) = test_quorum_key();
    let provider = TestProvider::new(contract, pubkey);

    // 1. Active multi-item batch answered with a genuine signed single-item
    // proof layout in V1 `Proof` (proves item 0 / RECIPIENT_A and prunes the
    // right subtree containing item 1 / RECIPIENT_B): valid for single-item
    // verification, but the merged verifier must fail strictly.
    let batch = multi_item_batch(token_id);
    let single_grovedb_proof = build_grovedb_proof(token_id, SecondRecipient::Pruned, &active);
    let (single_root, single_balance) = Drive::verify_token_balance_for_identity_id(
        &single_grovedb_proof,
        token_id.into_buffer(),
        RECIPIENT_A.into_buffer(),
        true,
        &active,
    )
    .expect("pruned single-item proof must verify as a single-item proof");
    assert_eq!(single_balance, Some(RECIPIENT_A_BALANCE));
    let active_metadata = test_metadata(active.protocol_version);
    let signed_single_proof = sign_proof(
        &secret_key,
        &active_metadata,
        single_grovedb_proof,
        single_root,
    );
    let multi_with_single_layout = WaitForStateTransitionResultResponse {
        version: Some(Version::V1(WaitForStateTransitionResultResponseV1 {
            transaction_receipt: None,
            result: Some(V1Result::Proof(signed_single_proof)),
            metadata: Some(active_metadata),
            state_before_block: None,
        })),
    };
    let err = verify_state_transition_proof_outcome_for_query_version(
        &batch,
        &multi_with_single_layout,
        Network::Regtest,
        &provider,
        &active,
        &active,
    )
    .expect_err("single-item proof layout for an active multi-item batch must fail strictly");
    assert!(
        matches!(&err, Error::GroveDBError { .. }),
        "expected GroveDBError for mismatched single-item layout on multi-item batch, got {err:?}"
    );

    // 2. Single-item batch answered with a genuine signed merged multi-item
    // proof layout (which proves additional keys / extra subtrees) at a
    // non-subset producer version fails strictly in Drive's exact query check.
    let single = single_item_batch(token_id);
    let merged_grovedb_proof = build_grovedb_proof(token_id, SecondRecipient::Revealed, latest);
    let merged_root = Drive::verify_state_transition_proof_root_before_contract_build(
        &batch,
        &merged_grovedb_proof,
        &active,
        &active,
    )
    .expect("preliminary root check")
    .expect("merged batch returns a preliminary root");
    let pre_owner_balance_version = PlatformVersion::get(13).expect("PV13 exists");
    let pv13_metadata = test_metadata(pre_owner_balance_version.protocol_version);
    let signed_merged_for_single = sign_proof(
        &secret_key,
        &pv13_metadata,
        merged_grovedb_proof,
        merged_root,
    );
    let single_with_merged_layout = WaitForStateTransitionResultResponse {
        version: Some(Version::V1(WaitForStateTransitionResultResponseV1 {
            transaction_receipt: None,
            result: Some(V1Result::Proof(signed_merged_for_single)),
            metadata: Some(pv13_metadata),
            state_before_block: None,
        })),
    };
    let single_request = BroadcastStateTransitionRequest {
        witness: Vec::new(),
        state_transition: single.serialize_to_bytes().expect("serialize single"),
    };
    let err = StateTransitionProofOutcome::maybe_from_proof_with_metadata(
        single_request,
        single_with_merged_layout,
        Network::Regtest,
        latest,
        &provider,
    )
    .expect_err("merged multi-item proof layout for a single-item batch must fail strictly");
    assert!(
        matches!(err, Error::GroveDBError { .. } | Error::DriveError { .. }),
        "expected GroveDBError or DriveError for mismatched merged layout on single-item batch, got {err:?}"
    );
}
