//! Generate deterministic signed responses for strict and affected-state waits, as a node
//! answers the version 1 wait the SDK sends from protocol version 16, one of them with the
//! state before the transition's block and the receipt of the transition in its block.

use dapi_grpc::platform::v0::tenderdash_block_proof::{BlockId, Header};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    wait_for_state_transition_result_response_v1::{Result as WaitResult, TransactionReceipt},
    StateBeforeBlock, WaitForStateTransitionResultResponseV1,
};
use dapi_grpc::platform::v0::{
    wait_for_state_transition_result_request, wait_for_state_transition_result_response,
    BroadcastStateTransitionRequest, Proof, ResponseMetadata, TenderdashBlockProof,
    TenderdashTransactionProof, WaitForStateTransitionResultRequest,
    WaitForStateTransitionResultResponse,
};
use dapi_grpc::Message;
use dpp::address_funds::AddressWitness;
use dpp::block::block_info::BlockInfo;
use dpp::bls::SecretKey;
use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
use dpp::dashcore::signer;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::config::moderation::{ContractModerationConfig, ContractModerators};
use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
use dpp::data_contract::DataContract;
use dpp::document::{Document, DocumentV0};
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, IdentityV0, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::{platform_value, BinaryData, Value};
use dpp::serialization::{PlatformSerializable, PlatformSerializableWithPlatformVersion};
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::batch_transition::document_create_transition::DocumentFromCreateTransition;
use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::contract_user_moderation_transition::methods::ContractUserModerationTransitionMethodsV0;
use dpp::state_transition::contract_user_moderation_transition::{
    ContractUserModerationAction, ContractUserModerationTransition,
};
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive::drive::Drive;
use drive::util::test_helpers::setup::{setup_document, setup_drive_with_initial_state_structure};
use drive_proof_verifier::block_proof::{
    block_id_hash, header_hash, merkle_root, result_leaf, state_id_hash, transaction_hash,
    MerkleTree,
};
use serde_json::json;
use std::collections::BTreeMap;
use tenderdash_abci::{
    proto::types::{
        BlockId as SignedBlockId, CanonicalVote, Commit, PartSetHeader, SignedMsgType, StateId,
    },
    signatures::{Hashable, Signable},
};

const CONTRACT_ID: [u8; 32] = [0x41; 32];
const OWNER_ID: [u8; 32] = [0x42; 32];
const TARGET_ID: [u8; 32] = [0x53; 32];
const ENTROPY: [u8; 32] = [0x43; 32];
/// The quorum that signs every block of the fixture's chain.
const QUORUM_HASH: [u8; 32] = [0x46; 32];
/// The gas the document create's execution result reports.
const GAS_USED: i64 = 1_234;

#[derive(Debug)]
struct FixtureSigner;

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for FixtureSigner {
    async fn sign(&self, _: &IdentityPublicKey, data: &[u8]) -> Result<BinaryData, ProtocolError> {
        Ok(signer::sign(data, &[1; 32])?.to_vec().into())
    }

    async fn sign_create_witness(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Ok(AddressWitness::P2pkh {
            signature: self.sign(key, data).await?,
        })
    }

    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

fn quorum_secret() -> SecretKey {
    SecretKey::from_ikm(b"authenticated state transition wait regression").expect("quorum secret")
}

fn contract() -> DataContract {
    let mut contract = DataContract::from_value(
        platform_value!({
            "$formatVersion": "0",
            "id": CONTRACT_ID.to_vec(),
            "ownerId": OWNER_ID.to_vec(),
            "version": 1,
            "documentSchemas": {
                "note": {
                    "type": "object",
                    "documentsMutable": true,
                    "properties": {
                        "a": {"type": "string", "maxLength": 32, "position": 0}
                    },
                    "required": ["a"],
                    "additionalProperties": false
                }
            }
        }),
        false,
        PlatformVersion::latest(),
    )
    .expect("note contract");
    contract.set_config(contract.config().clone().with_moderation(Some(
        ContractModerationConfig {
            banlist: true,
            suspensions: false,
            warnings: false,
            moderators: ContractModerators::ContractOwner,
        },
    )));
    contract
}

fn identity_key() -> IdentityPublicKey {
    IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: 1,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::CRITICAL,
        key_type: KeyType::ECDSA_SECP256K1,
        data: EcdsaSecretKey::from_bytes(&[1; 32])
            .expect("identity secret")
            .public_key()
            .to_compressed()
            .to_vec()
            .into(),
        ..Default::default()
    })
}

fn root(drive: &Drive) -> Vec<u8> {
    drive
        .grove
        .root_hash(None, &PlatformVersion::latest().drive.grove_version)
        .unwrap()
        .expect("GroveDB root")
        .to_vec()
}

/// The metadata of the block at `height`, which the fixture's quorum signs.
fn metadata_at(height: u64, time_ms: u64) -> ResponseMetadata {
    ResponseMetadata {
        height,
        core_chain_locked_height: 1,
        time_ms,
        protocol_version: PlatformVersion::latest().protocol_version,
        chain_id: "dash-test-chain".into(),
        ..Default::default()
    }
}

/// `grovedb_proof` signed by the fixture's quorum for the block `metadata` names, whose state
/// root is `app_hash`.
fn signed_proof(
    grovedb_proof: Vec<u8>,
    app_hash: Vec<u8>,
    metadata: &ResponseMetadata,
    block_id: [u8; 32],
) -> Proof {
    let state_id = StateId {
        app_version: u64::from(metadata.protocol_version),
        core_chain_locked_height: metadata.core_chain_locked_height,
        time: metadata.time_ms,
        app_hash,
        height: metadata.height,
    };
    let vote = CanonicalVote {
        r#type: SignedMsgType::Precommit.into(),
        block_id: block_id.to_vec(),
        chain_id: metadata.chain_id.clone(),
        height: metadata.height as i64,
        round: 0,
        state_id: state_id
            .calculate_msg_hash(&metadata.chain_id, metadata.height as i64, 0)
            .expect("state ID hash"),
    };
    let digest = vote
        .calculate_sign_hash(
            &metadata.chain_id,
            106,
            &QUORUM_HASH,
            metadata.height as i64,
            0,
        )
        .expect("Tenderdash vote hash");
    Proof {
        grovedb_proof,
        quorum_hash: QUORUM_HASH.to_vec(),
        signature: quorum_secret()
            .sign(&digest)
            .expect("BLS signature")
            .to_bytes()
            .to_vec(),
        round: 0,
        block_id_hash: vote.block_id,
        quorum_type: 106,
    }
}

/// The proof a node makes of `transition` in `drive`'s current state, with that state's root.
fn transition_proof(drive: &Drive, transition: &StateTransition) -> (Vec<u8>, Vec<u8>) {
    let proof = drive
        .prove_state_transition(transition, None, PlatformVersion::latest())
        .expect("transition proof")
        .data
        .expect("valid proof query");
    (proof, root(drive))
}

/// The id of block 99, the block the transition's block follows. Only its hash is compared,
/// with the one a proof of the state block 99 left is signed under.
fn block_99_id() -> BlockId {
    BlockId {
        hash: vec![0x44; 32],
        part_set_total: 1,
        part_set_hash: vec![0xbb; 32],
        state_id: vec![0xcc; 32],
    }
}

/// Block 100, which holds `transaction` alone, executed, and left the state `app_hash`, signed
/// by the fixture's quorum and following block 99: the block a node's receipt of the
/// transaction carries. Its header says of the block what `metadata` says of the state.
fn transition_block(
    transaction: &[u8],
    app_hash: &[u8],
    metadata: &ResponseMetadata,
) -> TenderdashBlockProof {
    let header = Header {
        block_version: 14,
        app_version: u64::from(metadata.protocol_version),
        chain_id: metadata.chain_id.clone(),
        height: metadata.height,
        core_chain_locked_height: metadata.core_chain_locked_height,
        time_seconds: (metadata.time_ms / 1_000) as i64,
        time_nanos: ((metadata.time_ms % 1_000) * 1_000_000) as i32,
        last_block_id: Some(block_99_id()),
        last_commit_hash: vec![1; 32],
        data_hash: merkle_root(&[transaction_hash(transaction)]).to_vec(),
        validators_hash: vec![3; 32],
        next_validators_hash: vec![4; 32],
        consensus_hash: vec![5; 32],
        next_consensus_hash: vec![6; 32],
        app_hash: app_hash.to_vec(),
        results_hash: merkle_root(&[result_leaf(0, &[], GAS_USED)]).to_vec(),
        evidence_hash: vec![9; 32],
        proposer_pro_tx_hash: vec![10; 32],
        proposed_app_version: u64::from(metadata.protocol_version),
    };
    let block_id = BlockId {
        hash: header_hash(&header).to_vec(),
        part_set_total: 1,
        part_set_hash: vec![0xdd; 32],
        state_id: state_id_hash(&header).expect("block state id").to_vec(),
    };
    let commit = Commit {
        height: header.height as i64,
        round: 0,
        block_id: Some(SignedBlockId {
            hash: block_id.hash.clone(),
            part_set_header: Some(PartSetHeader {
                total: block_id.part_set_total,
                hash: block_id.part_set_hash.clone(),
            }),
            state_id: block_id.state_id.clone(),
        }),
        quorum_hash: QUORUM_HASH.to_vec(),
        ..Default::default()
    };
    let digest = commit
        .calculate_sign_hash(&header.chain_id, 106, &QUORUM_HASH, header.height as i64, 0)
        .expect("Tenderdash commit hash");
    TenderdashBlockProof {
        header: Some(header),
        block_id: Some(block_id),
        round: 0,
        quorum_hash: QUORUM_HASH.to_vec(),
        quorum_type: 106,
        signature: quorum_secret()
            .sign(&digest)
            .expect("BLS signature")
            .to_bytes()
            .to_vec(),
    }
}

/// The receipt a node sends of `transaction`, the one transaction of `block`, executed.
fn receipt_in(block: TenderdashBlockProof, transaction: &[u8]) -> TransactionReceipt {
    TransactionReceipt {
        code: 0,
        result_data: Vec::new(),
        gas_used: GAS_USED,
        block_proof: Some(block),
        transaction_proof: Some(TenderdashTransactionProof {
            index: 0,
            total: 1,
            transaction_path: MerkleTree::new(&[transaction_hash(transaction)], &[0])
                .paths
                .remove(0),
            result_path: MerkleTree::new(&[result_leaf(0, &[], GAS_USED)], &[0])
                .paths
                .remove(0),
        }),
    }
}

/// A version 1 answer with the proof of `drive`'s current state at block 100, and the state
/// before that block when the node proved it. A node sends that state only beside the receipt
/// of the transition in block 100, and signs the proof of block 100 under that block's id.
fn wait_response(
    drive: &Drive,
    transition: &StateTransition,
    state_before_block: Option<StateBeforeBlock>,
) -> WaitForStateTransitionResultResponse {
    let metadata = metadata_at(100, 1_000_000);
    let (grovedb_proof, app_hash) = transition_proof(drive, transition);
    let (block_id, transaction_receipt) = match &state_before_block {
        Some(_) => {
            let transaction = transition
                .serialize_to_bytes()
                .expect("signed transition bytes");
            let block = transition_block(&transaction, &app_hash, &metadata);
            let block_id =
                block_id_hash(block.block_id.as_ref().expect("block id")).expect("block id hash");
            (block_id, Some(receipt_in(block, &transaction)))
        }
        None => ([0x45; 32], None),
    };
    let proof = signed_proof(grovedb_proof, app_hash, &metadata, block_id);
    WaitForStateTransitionResultResponse {
        version: Some(wait_for_state_transition_result_response::Version::V1(
            WaitForStateTransitionResultResponseV1 {
                result: Some(WaitResult::Proof(proof)),
                metadata: Some(metadata),
                state_before_block,
                transaction_receipt,
                state_after_block: None,
            },
        )),
    }
}

/// The state of a transition's keys at block 99, the block before the one that ran it, signed
/// for that block. A tampered one is signed over `signed_root`, a root its proof does not have.
fn state_before_block(
    (grovedb_proof, app_hash): (Vec<u8>, Vec<u8>),
    signed_root: Option<Vec<u8>>,
) -> StateBeforeBlock {
    let metadata = metadata_at(99, 999_000);
    StateBeforeBlock {
        proof: Some(signed_proof(
            grovedb_proof,
            signed_root.unwrap_or(app_hash),
            &metadata,
            block_id_hash(&block_99_id()).expect("block id hash"),
        )),
        metadata: Some(metadata),
    }
}

/// What the SDK sends from protocol version 16: a version 1 wait that asks for the state
/// before the block.
fn wait_request(transition: &StateTransition) -> WaitForStateTransitionResultRequest {
    WaitForStateTransitionResultRequest {
        version: Some(wait_for_state_transition_result_request::Version::V1(
            wait_for_state_transition_result_request::WaitForStateTransitionResultRequestV1 {
                state_transition_hash: transition
                    .transaction_id()
                    .expect("transition hash")
                    .to_vec(),
                prove: true,
                request_user_balance: false,
                prove_state_before_block: true,
            },
        )),
    }
}

fn case(
    drive: &Drive,
    transition: &StateTransition,
    state_before_block: Option<StateBeforeBlock>,
) -> serde_json::Value {
    let bytes = transition
        .serialize_to_bytes()
        .expect("signed transition bytes");
    let broadcast = BroadcastStateTransitionRequest {
        witness: Vec::new(),
        state_transition: bytes.clone(),
    };
    let response = wait_response(drive, transition, state_before_block);
    json!({
        "transition_bytes": bytes,
        "broadcast_request_bytes": broadcast.encode_to_vec(),
        "wait_request_bytes": wait_request(transition).encode_to_vec(),
        "response": response,
        "response_bytes": response.encode_to_vec(),
        "state_root": root(drive)
    })
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let output = std::env::args_os()
        .nth(1)
        .ok_or("supply the fixture output path")?;
    let pv = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(pv));
    let contract = contract();
    drive.insert_contract(&contract, BlockInfo::default(), true, None, pv)?;
    let owner = Identity::V0(IdentityV0 {
        id: OWNER_ID.into(),
        public_keys: BTreeMap::from([(1, identity_key())]),
        balance: 1_000_000,
        revision: 1,
    });
    drive.add_new_identity(owner.clone(), false, &BlockInfo::default(), true, None, pv)?;
    let unban = ContractUserModerationTransition::try_from_identity_with_signer(
        &owner,
        &1,
        CONTRACT_ID.into(),
        ContractUserModerationAction::Unban {
            identity_id: TARGET_ID.into(),
        },
        1,
        0,
        &FixtureSigner,
        pv,
        None,
    )
    .await?;
    // The list already lacks the user. Its proof cannot establish an unban executed.
    let snapshot = case(&drive, &unban, None);
    let document = Document::V0(DocumentV0 {
        id: [0x44; 32].into(),
        owner_id: OWNER_ID.into(),
        revision: Some(1),
        properties: BTreeMap::from([("a".into(), Value::Text("alpha".into()))]),
        ..Default::default()
    });
    let create = BatchTransition::new_document_creation_transition_from_document(
        document,
        contract.document_type_for_name("note")?,
        ENTROPY,
        &identity_key(),
        2,
        0,
        None,
        &FixtureSigner,
        pv,
        None,
    )
    .await?;
    let StateTransition::Batch(ref batch) = create else {
        panic!("document batch")
    };
    let Some(BatchedTransitionRef::Document(DocumentTransition::Create(transition))) =
        batch.first_transition()
    else {
        panic!("document create")
    };
    let committed = Document::try_from_create_transition(
        transition,
        OWNER_ID.into(),
        &BlockInfo {
            time_ms: 1_000_000,
            height: 100,
            core_height: 1,
            ..Default::default()
        },
        &contract,
        &contract.document_type_for_name("note")?,
        pv,
    )?;
    // The state of the create's keys in block 99, before the block that ran it: no document
    let before = transition_proof(&drive, &create);
    setup_document(
        &drive,
        &committed,
        &contract,
        contract.document_type_for_name("note")?,
        None,
    );
    let after_root = root(&drive);
    // The same create, answered with the state before its block as a node that was asked in
    // time proves it, and with one signed over a root its proof does not have
    let mut pair = case(
        &drive,
        &create,
        Some(state_before_block(before.clone(), None)),
    );
    pair["state_root_before"] = json!(before.1);
    pair["tampered_response_bytes"] = json!(wait_response(
        &drive,
        &create,
        Some(state_before_block(before, Some(after_root))),
    )
    .encode_to_vec());
    let quorum_public_key: Vec<u8> = quorum_secret().public_key().to_bytes().to_vec();
    let vectors = json!({
        "fixture_format_version": 2,
        "protocol_version": pv.protocol_version,
        "generator": "packages/rs-drive-abci/examples/generate_wasm_state_transition_wait_vectors.rs",
        "quorum_public_key": quorum_public_key,
        "inputs": { "height": 100, "time_ms": 1_000_000, "core_chain_locked_height": 1 },
        "contract_bytes": contract.serialize_to_bytes_with_platform_version(pv)?,
        "snapshot": snapshot,
        "execution": case(&drive, &create, None),
        "pair": pair
    });
    std::fs::write(
        output,
        format!("{}\n", serde_json::to_string_pretty(&vectors)?),
    )?;
    Ok(())
}
