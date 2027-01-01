//! Genuine signed proofs of the state before and after the block of a state transition, run
//! through the verifier a client uses.
// The module is shared between suites, and this one uses only a part of it.
#[allow(dead_code)]
mod signed_response;

use dapi_grpc::platform::v0::tenderdash_block_proof::{BlockId, Header};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::wait_for_state_transition_result_response_v1::{
    Error as WaitError, Result as WaitV1Result, TransactionReceipt,
};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    wait_for_state_transition_result_response_v0::Result as WaitResult, StateAfterBlock,
    StateBeforeBlock, Version, WaitForStateTransitionResultResponseV0,
    WaitForStateTransitionResultResponseV1,
};
use dapi_grpc::platform::v0::{
    BroadcastStateTransitionRequest, Proof, ResponseMetadata, TenderdashBlockProof,
    TenderdashTransactionProof, WaitForStateTransitionResultResponse,
};
use dpp::address_funds::PlatformAddress;
use dpp::block::block_info::BlockInfo;
use dpp::bls::SecretKey;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
use dpp::data_contract::config::fee_shares::{
    ContractFeeShareAllocation, ContractFeeShareClaimState, ContractFeeShareHolding,
    ContractFeeShares,
};
use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
use dpp::data_contract::document_type::action_fees::{ContractFeePot, ContractFeePotLastClaim};
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::data_contract::TokenConfiguration;
use dpp::document::{Document, DocumentV0Getters};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::platform_value::string_encoding::Encoding;
use dpp::platform_value::Value;
use dpp::prelude::{CoreBlockHeight, DataContract, Identifier, Identity};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransition, DocumentTransition,
};
use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
use dpp::state_transition::batch_transition::document_create_transition::{
    DocumentCreateTransition, DocumentCreateTransitionV0, DocumentFromCreateTransition,
};
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use dpp::state_transition::contract_fee_claim_transition::v0::ContractFeeClaimTransitionV0;
use dpp::state_transition::contract_fee_claim_transition::ContractFeeClaimTransition;
use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::proof_result::{EntryState, StateEntry, StateKey, StateValue};
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::util::batch::drive_op_batch::{ContractFeePotOperationType, IdentityOperationType};
use drive::util::batch::DriveOperation;
use drive::util::object_size_info::DocumentInfo::DocumentRefInfo;
use drive::util::object_size_info::{DocumentAndContractInfo, OwnedDocumentInfo};
use drive::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use drive_proof_verifier::block_proof::{
    block_id_hash, header_hash, merkle_root, result_leaf, state_id_hash, transaction_hash,
    BlockProofError, MerkleTree,
};
use drive_proof_verifier::{
    owner_pot_claim_proof_shows_fee_shares,
    verify_state_transition_refusal_around_verified_inclusion,
    verify_state_transition_result_around_block,
    verify_state_transition_result_around_verified_inclusion, verify_wait_inclusion,
    ContextProvider, ContextProviderError, RefusalStateAroundBlock, RefusalStateVerification,
    StateBeforeBlockVerification, StateTransitionRefusalAroundBlock,
    StateTransitionResultAroundBlock, VerifiedTransactionReceipt,
};
use serde_json::json;
use signed_response::{signed_by_quorum_for_block, Provider, NEWER_PROTOCOL_VERSION};
use tenderdash_abci::proto::types::{BlockId as SignedBlockId, Commit, PartSetHeader};
use tenderdash_abci::signatures::Signable;
use std::collections::BTreeMap;
use std::sync::Arc;

const TRANSFER_AMOUNT: u64 = 500_000;
const BLOCK_HEIGHT: u64 = 10;

/// A credit transfer, the proofs of its keys before and after a block that applies it, each
/// signed for its own block, and the balances the sender and the recipient started with.
struct Fixture {
    request: BroadcastStateTransitionRequest,
    before: (Proof, ResponseMetadata),
    after: TransitionBlockState,
    sender_balance: u64,
    /// `None` when the recipient does not exist before the transfer's block
    recipient_balance: Option<u64>,
    recipient_balance_after: u64,
}

/// A quorum that signs a block of a fixture: its hash, its key, and the Core height the block
/// is chain locked at, which a client looks the quorum's key up with.
struct SigningQuorum {
    hash: [u8; 32],
    secret: [u8; 32],
    core_chain_locked_height: u32,
}

/// The quorum `signed_response::Provider` knows.
const TEST_QUORUM: SigningQuorum = SigningQuorum {
    hash: [2; 32],
    secret: [1; 32],
    core_chain_locked_height: 1,
};

/// The quorum of the block before a rotation, and the one of the block after it, each chain
/// locked at its own Core height.
const BEFORE_ROTATION: SigningQuorum = SigningQuorum {
    hash: [4; 32],
    secret: [4; 32],
    core_chain_locked_height: 100,
};
const AFTER_ROTATION: SigningQuorum = SigningQuorum {
    hash: [5; 32],
    secret: [5; 32],
    core_chain_locked_height: 108,
};

impl SigningQuorum {
    fn secret_key(&self) -> SecretKey {
        SecretKey::from_be_bytes(&self.secret).unwrap()
    }
}

/// Knows no contracts or tokens, and answers the key of each quorum of a rotation only for the
/// Core height its block is chain locked at, as a provider that follows rotations does.
struct RotationProvider;
impl ContextProvider for RotationProvider {
    fn get_data_contract(
        &self,
        _: &Identifier,
        _: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        Ok(None)
    }
    fn get_token_configuration(
        &self,
        _: &Identifier,
    ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
        Ok(None)
    }
    fn get_quorum_public_key(
        &self,
        kind: u32,
        hash: [u8; 32],
        core_chain_locked_height: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        assert_eq!(kind, 106);
        [&BEFORE_ROTATION, &AFTER_ROTATION]
            .into_iter()
            .find(|quorum| {
                quorum.hash == hash && quorum.core_chain_locked_height == core_chain_locked_height
            })
            .map(|quorum| quorum.secret_key().public_key().to_bytes())
            .ok_or_else(|| {
                ContextProviderError::InvalidQuorum(format!(
                    "no quorum {} at Core height {core_chain_locked_height}",
                    hex::encode(hash)
                ))
            })
    }
    fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
        Ok(1)
    }
}

fn metadata_at(
    height: u64,
    protocol_version: u32,
    core_chain_locked_height: u32,
) -> ResponseMetadata {
    ResponseMetadata {
        height,
        core_chain_locked_height,
        time_ms: 1_700_000_000_000 + height * 3_000,
        protocol_version,
        chain_id: "dash-testnet-51".into(),
        ..Default::default()
    }
}

/// The gas the transition's execution result reports.
const GAS_USED: i64 = 1_234;

/// The state the transition's block left, as a node answers with it: the proof of the
/// transition's keys, its metadata, and the receipt of the transition in that block. The
/// receipt's block is the one the proof is of: its header commits to the root the proof
/// verifies to, and the one signature of that block's commit is on both.
type TransitionBlockState = (Proof, ResponseMetadata, TransactionReceipt);

/// The id of the block these tests' chain has at `height`, for a block before the
/// transition's. Only its hash is ever compared, with the id the transition's block follows.
fn earlier_block_id(height: u64) -> BlockId {
    BlockId {
        hash: vec![height as u8; 32],
        part_set_total: 1,
        part_set_hash: vec![0xbb; 32],
        state_id: vec![0xcc; 32],
    }
}

/// The block that holds `transaction` alone, with the result code `code` (0 when it executed,
/// any other code when the block refused it after its signer paid), and left the state `root`
/// at `metadata`, as `quorum` signed it, following [`earlier_block_id`]: what a node's receipt
/// of the transaction carries. Its header says of the block what `metadata` says of the
/// state, so its state id is the one a proof of `root` at `metadata` is signed under.
fn transition_block(
    transaction: &[u8],
    code: u32,
    root: [u8; 32],
    metadata: &ResponseMetadata,
    quorum: &SigningQuorum,
) -> TenderdashBlockProof {
    let header = Header {
        block_version: 14,
        app_version: u64::from(metadata.protocol_version),
        chain_id: metadata.chain_id.clone(),
        height: metadata.height,
        core_chain_locked_height: metadata.core_chain_locked_height,
        time_seconds: (metadata.time_ms / 1_000) as i64,
        time_nanos: ((metadata.time_ms % 1_000) * 1_000_000) as i32,
        last_block_id: Some(earlier_block_id(metadata.height - 1)),
        last_commit_hash: vec![1; 32],
        data_hash: merkle_root(&[transaction_hash(transaction)]).to_vec(),
        validators_hash: vec![3; 32],
        next_validators_hash: vec![4; 32],
        consensus_hash: vec![5; 32],
        next_consensus_hash: vec![6; 32],
        app_hash: root.to_vec(),
        results_hash: merkle_root(&[result_leaf(code, &[], GAS_USED)]).to_vec(),
        evidence_hash: vec![9; 32],
        proposer_pro_tx_hash: vec![10; 32],
        proposed_app_version: u64::from(metadata.protocol_version),
    };
    let block_id = BlockId {
        hash: header_hash(&header).to_vec(),
        part_set_total: 1,
        part_set_hash: vec![0xdd; 32],
        state_id: state_id_hash(&header).unwrap().to_vec(),
    };
    sign_block(
        TenderdashBlockProof {
            header: Some(header),
            block_id: Some(block_id),
            round: 1,
            quorum_hash: quorum.hash.to_vec(),
            quorum_type: 106,
            signature: Vec::new(),
        },
        quorum,
    )
}

/// `block` with the signature `quorum` gives the precommit vote for it.
fn sign_block(mut block: TenderdashBlockProof, quorum: &SigningQuorum) -> TenderdashBlockProof {
    let header = block.header.as_ref().unwrap();
    let block_id = block.block_id.clone().unwrap();
    let height = header.height as i64;
    let round = block.round as i32;
    let commit = Commit {
        height,
        round,
        block_id: Some(SignedBlockId {
            hash: block_id.hash,
            part_set_header: Some(PartSetHeader {
                total: block_id.part_set_total,
                hash: block_id.part_set_hash,
            }),
            state_id: block_id.state_id,
        }),
        quorum_hash: quorum.hash.to_vec(),
        ..Default::default()
    };
    let digest = commit
        .calculate_sign_hash(&header.chain_id, 106, &quorum.hash, height, round)
        .unwrap();
    block.signature = quorum
        .secret_key()
        .sign(&digest)
        .unwrap()
        .to_bytes()
        .to_vec();
    block
}

/// The receipt a node sends of `transaction`, the one transaction of `block`, which holds it
/// with the result code `code`.
fn receipt_in(block: TenderdashBlockProof, transaction: &[u8], code: u32) -> TransactionReceipt {
    TransactionReceipt {
        code,
        result_data: Vec::new(),
        gas_used: GAS_USED,
        block_proof: Some(block),
        transaction_proof: Some(TenderdashTransactionProof {
            index: 0,
            total: 1,
            transaction_path: MerkleTree::new(&[transaction_hash(transaction)], &[0])
                .paths
                .remove(0),
            result_path: MerkleTree::new(&[result_leaf(code, &[], GAS_USED)], &[0])
                .paths
                .remove(0),
        }),
    }
}

/// The root of the state `drive` holds.
fn state_root(drive: &Drive, platform_version: &PlatformVersion) -> [u8; 32] {
    drive
        .grove
        .root_hash(None, &platform_version.drive.grove_version)
        .unwrap()
        .unwrap()
}

/// Wraps `bytes`, a proof of `root` at `metadata`, in the signature `quorum` gives the block
/// this chain has at that height, a block before the transition's.
fn signed_before_transition_block(
    bytes: Vec<u8>,
    metadata: &ResponseMetadata,
    root: [u8; 32],
    quorum: &SigningQuorum,
) -> Proof {
    assert!(metadata.height < BLOCK_HEIGHT);
    signed_by_quorum_for_block(
        bytes,
        metadata,
        root,
        quorum.hash,
        &quorum.secret_key(),
        block_id_hash(&earlier_block_id(metadata.height))
            .unwrap()
            .to_vec(),
    )
}

/// The proof of the transition's keys in the state `drive` holds, signed as the state the
/// block at `height` left, a block before the transition's.
fn signed_proof_at(
    drive: &Drive,
    transition: &StateTransition,
    height: u64,
    platform_version: &PlatformVersion,
    quorum: &SigningQuorum,
) -> (Proof, ResponseMetadata) {
    let bytes = drive
        .prove_state_transition(transition, None, platform_version)
        .unwrap()
        .into_data()
        .unwrap();
    let root = state_root(drive, platform_version);
    let metadata = metadata_at(
        height,
        platform_version.protocol_version,
        quorum.core_chain_locked_height,
    );

    (
        signed_before_transition_block(bytes, &metadata, root, quorum),
        metadata,
    )
}

/// The proof of the transition's keys in the state `drive` holds, signed as the state the
/// transition's block left, with the receipt of the transition in that block. The block's
/// header commits to the root the proof verifies to, and the proof is signed under that
/// block's id, so the proof and the receipt are of one block, as a node's are.
fn transition_block_state(
    drive: &Drive,
    transition: &StateTransition,
    quorum: &SigningQuorum,
) -> TransitionBlockState {
    transition_block_state_with_code(drive, transition, quorum, 0)
}

/// [`transition_block_state`] of a block that holds the transition with the result code
/// `code`: 0 when it executed it, any other code when it refused it after its signer paid.
fn transition_block_state_with_code(
    drive: &Drive,
    transition: &StateTransition,
    quorum: &SigningQuorum,
    code: u32,
) -> TransitionBlockState {
    let platform_version = PlatformVersion::latest();
    let bytes = drive
        .prove_state_transition(transition, None, platform_version)
        .unwrap()
        .into_data()
        .unwrap();
    let root = state_root(drive, platform_version);
    let metadata = metadata_at(
        BLOCK_HEIGHT,
        platform_version.protocol_version,
        quorum.core_chain_locked_height,
    );
    let transaction = transition.serialize_to_bytes().unwrap();
    let block = transition_block(&transaction, code, root, &metadata, quorum);
    let proof = signed_by_quorum_for_block(
        bytes,
        &metadata,
        root,
        quorum.hash,
        &quorum.secret_key(),
        block_id_hash(block.block_id.as_ref().unwrap())
            .unwrap()
            .to_vec(),
    );

    (proof, metadata, receipt_in(block, &transaction, code))
}

fn fixture() -> Fixture {
    fixture_with(true, PlatformVersion::latest().protocol_version)
}

/// A transfer whose recipient exists before its block or is created in it, with the proof of
/// the state before the block made and signed at `before_protocol_version`.
fn fixture_with(recipient_exists_before: bool, before_protocol_version: u32) -> Fixture {
    fixture_signed_by(
        recipient_exists_before,
        before_protocol_version,
        [&TEST_QUORUM, &TEST_QUORUM],
    )
}

/// The same, with the block before the transfer's signed by the first quorum and the
/// transfer's block by the second.
fn fixture_signed_by(
    recipient_exists_before: bool,
    before_protocol_version: u32,
    [before_quorum, after_quorum]: [&SigningQuorum; 2],
) -> Fixture {
    let platform_version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let add = |identity: &Identity| {
        drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .unwrap()
    };

    let sender = Identity::random_identity(3, Some(1), platform_version).unwrap();
    let recipient = Identity::random_identity(3, Some(2), platform_version).unwrap();
    add(&sender);
    if recipient_exists_before {
        add(&recipient);
    }

    let transition: StateTransition =
        IdentityCreditTransferTransition::V0(IdentityCreditTransferTransitionV0 {
            identity_id: sender.id(),
            recipient_id: recipient.id(),
            amount: TRANSFER_AMOUNT,
            nonce: 1,
            ..Default::default()
        })
        .into();

    // The state the block before the transfer's left
    let before = signed_proof_at(
        &drive,
        &transition,
        BLOCK_HEIGHT - 1,
        PlatformVersion::get(before_protocol_version).unwrap(),
        before_quorum,
    );

    // What the transfer's block does to the two balances, creating the recipient first when it
    // did not exist before
    if !recipient_exists_before {
        add(&recipient);
    }
    drive
        .remove_from_identity_balance(
            sender.id().to_buffer(),
            TRANSFER_AMOUNT,
            &BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .unwrap();
    drive
        .add_to_identity_balance(
            recipient.id().to_buffer(),
            TRANSFER_AMOUNT,
            &BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .unwrap();

    // The state the transfer's block left
    let after = transition_block_state(&drive, &transition, after_quorum);

    Fixture {
        request: BroadcastStateTransitionRequest {
            witness: Vec::new(),
            state_transition: transition.serialize_to_bytes().unwrap(),
        },
        before,
        after,
        sender_balance: sender.balance(),
        recipient_balance: recipient_exists_before.then(|| recipient.balance()),
        recipient_balance_after: recipient.balance() + TRANSFER_AMOUNT,
    }
}

/// What a node answers the wait with: the proof of the state the transition's block left,
/// the receipt of the transition in that block, and the proof of the state before it.
fn response(
    after: TransitionBlockState,
    before: Option<(Proof, ResponseMetadata)>,
) -> WaitForStateTransitionResultResponse {
    let (proof, metadata, receipt) = after;
    WaitForStateTransitionResultResponse {
        version: Some(Version::V0(WaitForStateTransitionResultResponseV0 {
            result: Some(WaitResult::Proof(proof)),
            metadata: Some(metadata),
            state_before_block: before.map(|(proof, metadata)| StateBeforeBlock {
                proof: Some(proof),
                metadata: Some(metadata),
            }),
            transaction_receipt: Some(receipt),
        })),
    }
}

/// The receipt `response` carries.
fn receipt_of(
    response: &mut WaitForStateTransitionResultResponse,
) -> &mut Option<TransactionReceipt> {
    let Some(Version::V0(wait)) = &mut response.version else {
        unreachable!()
    };
    &mut wait.transaction_receipt
}

fn verify_with(
    provider: &dyn ContextProvider,
    request: BroadcastStateTransitionRequest,
    response: WaitForStateTransitionResultResponse,
) -> Result<StateTransitionResultAroundBlock, Box<drive_proof_verifier::Error>> {
    verify_state_transition_result_around_block(
        request,
        response,
        provider,
        PlatformVersion::latest(),
    )
    .map_err(Box::new)
}

fn verify(
    request: BroadcastStateTransitionRequest,
    response: WaitForStateTransitionResultResponse,
) -> Result<StateTransitionResultAroundBlock, Box<drive_proof_verifier::Error>> {
    verify_with(&Provider, request, response)
}

/// The sender's and the recipient's balances a transfer's proof holds, `None` for one that does
/// not exist.
type TransferBalances = (Option<u64>, Option<u64>);

/// The balances a transfer's proof holds.
fn balances(result: &StateTransitionProofResult) -> TransferBalances {
    let StateTransitionProofResult::VerifiedBalanceTransfer(sender, recipient) = result else {
        panic!("expected the balances of a credit transfer, got {result:?}");
    };
    (sender.balance, recipient.balance)
}

/// Verifies the fixture's pair and returns the balances before and after the block.
fn verified_balances(fixture: Fixture) -> (TransferBalances, TransferBalances) {
    let verified = verify(
        fixture.request,
        response(fixture.after, Some(fixture.before)),
    )
    .expect("expected both proofs to verify");
    let StateBeforeBlockVerification::Verified(before) = &verified.state_before_block else {
        panic!(
            "expected the state before the block, got {:?}",
            verified.state_before_block
        );
    };
    (balances(&before.state), balances(verified.outcome.result()))
}

#[test]
fn should_verify_the_state_before_and_after_the_block_of_a_credit_transfer() {
    let fixture = fixture();

    let verified = verify(
        fixture.request,
        response(fixture.after, Some(fixture.before)),
    )
    .expect("expected both proofs to verify");

    let StateBeforeBlockVerification::Verified(before) = &verified.state_before_block else {
        panic!(
            "expected the state before the block, got {:?}",
            verified.state_before_block
        );
    };

    // Each state is of its own block, and the two blocks follow one another
    assert_eq!(before.metadata.height, BLOCK_HEIGHT - 1);
    assert_eq!(verified.metadata.height, BLOCK_HEIGHT);

    // And the two states differ by what the block did
    assert_eq!(
        balances(&before.state),
        (Some(fixture.sender_balance), fixture.recipient_balance)
    );
    assert_eq!(
        balances(verified.outcome.result()),
        (
            Some(fixture.sender_balance - TRANSFER_AMOUNT),
            Some(fixture.recipient_balance_after)
        )
    );
}

#[test]
fn should_return_the_receipt_of_the_transition_in_the_block_between_the_two_states() {
    let fixture = fixture();

    let verified = verify(
        fixture.request,
        response(fixture.after, Some(fixture.before)),
    )
    .expect("expected the pair and its receipt to verify");

    let receipt = verified.receipt.expect("the receipt is verified");
    assert_eq!(receipt.height, BLOCK_HEIGHT);
    assert_eq!(receipt.height, verified.metadata.height);
    assert_eq!(receipt.block_time_ms, verified.metadata.time_ms);
    assert_eq!((receipt.code, receipt.gas_used), (0, GAS_USED));
    assert!(matches!(
        verified.state_before_block,
        StateBeforeBlockVerification::Verified(_)
    ));
}

/// A caller that verified the receipt itself, over the exact bytes it submitted, reads the pair
/// beside that receipt and gets it back as the result's. Without a receipt the pair is refused
/// there as well.
#[test]
fn should_read_the_pair_beside_a_receipt_the_caller_verified() {
    let fixture = fixture();
    let response = response(fixture.after, Some(fixture.before));
    let inclusion = verify_wait_inclusion(&fixture.request.state_transition, &response, &Provider)
        .expect("expected the receipt to verify")
        .expect("expected the answer to carry the receipt");

    let verified = verify_state_transition_result_around_verified_inclusion(
        fixture.request.clone(),
        response.clone(),
        Some(inclusion.clone()),
        &Provider,
        PlatformVersion::latest(),
    )
    .expect("expected the pair to verify beside its receipt");
    assert_eq!(verified.receipt, Some(inclusion));
    assert!(matches!(
        verified.state_before_block,
        StateBeforeBlockVerification::Verified(_)
    ));

    let error = verify_state_transition_result_around_verified_inclusion(
        fixture.request,
        response,
        None,
        &Provider,
        PlatformVersion::latest(),
    )
    .expect_err("a pair says nothing of the transition without its receipt");
    assert!(
        matches!(
            error,
            drive_proof_verifier::Error::InvalidBlockProof(
                BlockProofError::StateBeforeBlockWithoutReceipt
            )
        ),
        "{error:?}"
    );
}

/// The fixture is a block as a chain has it. A commit has one signature, over a vote that
/// names the block id and the state id, and the state id commits to the state root. So the
/// signature on the receipt's block and the one on the state proof are the same bytes, and
/// each verifier accepts them: the block's against the header, whose `app_hash` is then the
/// root, and the state proof's against the root its GroveDB proof verifies to. A receipt
/// adds no signature to an answer, it shows more of what the same vote covers.
#[test]
fn should_sign_the_receipts_block_and_its_state_proof_with_the_one_commit_signature() {
    let fixture = fixture();
    let (proof, _, receipt) = &fixture.after;
    let block = receipt.block_proof.as_ref().unwrap();

    assert_eq!(block.signature, proof.signature);
    assert_eq!(
        proof.block_id_hash,
        block_id_hash(block.block_id.as_ref().unwrap()).unwrap()
    );

    // And a header that commits to another state is not that block: the signature both
    // carry is not over it
    let mut of_another_state = response(fixture.after.clone(), Some(fixture.before.clone()));
    let receipt = receipt_of(&mut of_another_state).as_mut().unwrap();
    let block = receipt.block_proof.as_mut().unwrap();
    let header = block.header.as_mut().unwrap();
    header.app_hash[0] ^= 1;
    block.block_id = Some(BlockId {
        hash: header_hash(header).to_vec(),
        state_id: state_id_hash(header).unwrap().to_vec(),
        ..block.block_id.clone().unwrap()
    });
    let error = verify(fixture.request.clone(), of_another_state)
        .expect_err("expected a header of another state to be refused");
    assert!(
        matches!(
            *error,
            drive_proof_verifier::Error::InvalidSignature { .. }
                | drive_proof_verifier::Error::SignatureVerificationError { .. }
        ),
        "{error:?}"
    );

    verify(
        fixture.request,
        response(fixture.after, Some(fixture.before)),
    )
    .expect("expected the block and both state proofs to verify under that signature");
}

#[test]
fn should_refuse_the_state_before_the_block_without_the_receipt_of_that_block() {
    let fixture = fixture();
    let mut response = response(fixture.after, Some(fixture.before));
    *receipt_of(&mut response) = None;

    let error = verify(fixture.request, response)
        .expect_err("a pair says nothing of the transition without its receipt");

    assert!(
        matches!(
            *error,
            drive_proof_verifier::Error::InvalidBlockProof(
                BlockProofError::StateBeforeBlockWithoutReceipt
            )
        ),
        "{error:?}"
    );
}

/// A node that names another block of the same height as the transition's, one following
/// another block and signed by the same quorum, does not get the pair accepted as that
/// block's change.
#[test]
fn should_refuse_the_state_before_the_block_beside_the_receipt_of_another_block() {
    let fixture = fixture();
    let mut response = response(fixture.after, Some(fixture.before));
    let receipt = receipt_of(&mut response).as_mut().unwrap();
    let block = receipt.block_proof.take().unwrap();
    let mut header = block.header.clone().unwrap();
    header.last_block_id = Some(earlier_block_id(BLOCK_HEIGHT + 100));
    let block_id = BlockId {
        hash: header_hash(&header).to_vec(),
        state_id: state_id_hash(&header).unwrap().to_vec(),
        ..block.block_id.clone().unwrap()
    };
    receipt.block_proof = Some(sign_block(
        TenderdashBlockProof {
            header: Some(header),
            block_id: Some(block_id),
            ..block
        },
        &TEST_QUORUM,
    ));

    let error = verify(fixture.request, response)
        .expect_err("expected the receipt of another block to be refused");

    assert!(
        matches!(
            *error,
            drive_proof_verifier::Error::InvalidBlockProof(BlockProofError::ReceiptBlockMismatch {
                height: BLOCK_HEIGHT
            })
        ),
        "{error:?}"
    );
}

#[test]
fn should_verify_a_recipient_created_in_the_block_as_absent_before_it() {
    let fixture = fixture_with(false, PlatformVersion::latest().protocol_version);
    let sender_balance = fixture.sender_balance;
    let recipient_balance_after = fixture.recipient_balance_after;

    let (before, after) = verified_balances(fixture);

    assert_eq!(before, (Some(sender_balance), None));
    assert_eq!(
        after,
        (
            Some(sender_balance - TRANSFER_AMOUNT),
            Some(recipient_balance_after)
        )
    );
}

#[test]
fn should_not_read_a_state_before_the_block_that_a_node_at_protocol_version_15_signed() {
    // A node proves the state before a block from protocol version 16 on. A proof one at an
    // earlier version is said to have made is not read, and the response's own proof is
    // still verified
    let fixture = fixture_with(true, 15);

    let verified = verify(
        fixture.request,
        response(fixture.after, Some(fixture.before)),
    )
    .expect("expected the response's own proof to verify");

    assert!(matches!(
        verified.state_before_block,
        StateBeforeBlockVerification::NotReadable
    ));
}

#[test]
fn should_verify_a_response_without_a_state_before_the_block() {
    let fixture = fixture();

    let verified = verify(fixture.request, response(fixture.after, None))
        .expect("expected the response's proof to verify");

    assert!(matches!(
        verified.state_before_block,
        StateBeforeBlockVerification::NotInResponse
    ));
    assert_eq!(
        balances(verified.outcome.result()),
        (
            Some(fixture.sender_balance - TRANSFER_AMOUNT),
            Some(fixture.recipient_balance_after)
        )
    );
}

#[test]
fn should_refuse_a_state_before_the_block_that_its_block_did_not_sign() {
    let fixture = fixture();

    // The proof of the state after the block, passed off as the state the block before left:
    // the signature of the block before is over another root
    let passed_off = (
        Proof {
            grovedb_proof: fixture.after.0.grovedb_proof.clone(),
            ..fixture.before.0.clone()
        },
        fixture.before.1.clone(),
    );

    let error = verify(fixture.request, response(fixture.after, Some(passed_off)))
        .expect_err("expected the state before the block to be refused");

    assert!(
        matches!(
            *error,
            drive_proof_verifier::Error::InvalidSignature { .. }
                | drive_proof_verifier::Error::SignatureVerificationError { .. }
        ),
        "{error:?}"
    );
}

#[test]
fn should_refuse_a_state_before_the_block_signed_for_another_height() {
    let fixture = fixture();

    // The metadata says the block before, the signature is of the block itself: it names
    // the transition's block, not the one the transition's block follows
    let mislabelled = (fixture.after.0.clone(), fixture.before.1.clone());

    let error = verify(fixture.request, response(fixture.after, Some(mislabelled)))
        .expect_err("expected the state before the block to be refused");

    assert!(
        matches!(
            *error,
            drive_proof_verifier::Error::InvalidBlockProof(
                BlockProofError::ReceiptPreviousBlockMismatch {
                    height: BLOCK_HEIGHT
                }
            )
        ),
        "{error:?}"
    );
}

#[test]
fn should_verify_each_side_of_a_pair_against_its_own_quorum_across_a_rotation() {
    let fixture = fixture_signed_by(
        true,
        PlatformVersion::latest().protocol_version,
        [&BEFORE_ROTATION, &AFTER_ROTATION],
    );

    let verified = verify_with(
        &RotationProvider,
        fixture.request.clone(),
        response(fixture.after.clone(), Some(fixture.before.clone())),
    )
    .expect("expected each side to verify against its own quorum");
    assert!(matches!(
        verified.state_before_block,
        StateBeforeBlockVerification::Verified(_)
    ));

    // The state before the block carrying the signature of the block after it: the quorum it
    // names did not sign it
    let substituted = (
        Proof {
            signature: fixture.after.0.signature.clone(),
            ..fixture.before.0.clone()
        },
        fixture.before.1.clone(),
    );
    let error = verify_with(
        &RotationProvider,
        fixture.request,
        response(fixture.after, Some(substituted)),
    )
    .expect_err("expected the state before the block to be refused");
    assert!(
        matches!(
            *error,
            drive_proof_verifier::Error::InvalidSignature { .. }
                | drive_proof_verifier::Error::SignatureVerificationError { .. }
        ),
        "{error:?}"
    );
}

/// The fee the block that refused the fixture's transition took from its signer.
const REFUSAL_FEE: u64 = 7_000;

/// The result code of the fixture's refusal. Any code but 0 is one.
const REFUSAL_CODE: u32 = 40_216;

/// An identity update that disables a key its identity does not hold, the proofs of its keys
/// before and after a block that refuses it and takes the fee, each signed for its own block,
/// and the balance its owner started with.
struct RefusalFixture {
    request: BroadcastStateTransitionRequest,
    before: (Proof, ResponseMetadata),
    after: TransitionBlockState,
    owner_balance: u64,
}

fn refusal_fixture() -> RefusalFixture {
    refusal_fixture_with(REFUSAL_CODE, PlatformVersion::latest().protocol_version)
}

/// The fixture with the block holding the update with the result code `code`, and the proof
/// of the state before the block made and signed at `before_protocol_version`.
fn refusal_fixture_with(code: u32, before_protocol_version: u32) -> RefusalFixture {
    let platform_version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let owner = Identity::random_identity(3, Some(11), platform_version).unwrap();
    drive
        .add_new_identity(
            owner.clone(),
            false,
            &BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .unwrap();

    let transition: StateTransition = IdentityUpdateTransition::V0(IdentityUpdateTransitionV0 {
        identity_id: owner.id(),
        revision: 1,
        nonce: 1,
        disable_public_keys: vec![99],
        ..Default::default()
    })
    .into();

    // The state the block before the refusal's left
    let before = signed_proof_at(
        &drive,
        &transition,
        BLOCK_HEIGHT - 1,
        PlatformVersion::get(before_protocol_version).unwrap(),
        &TEST_QUORUM,
    );

    // What the block that refuses the update does to its keys: it takes the fee, and leaves
    // the revision and the key the update names as they were
    drive
        .remove_from_identity_balance(
            owner.id().to_buffer(),
            REFUSAL_FEE,
            &BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .unwrap();

    // The state the refusal's block left
    let after = transition_block_state_with_code(&drive, &transition, &TEST_QUORUM, code);

    RefusalFixture {
        request: BroadcastStateTransitionRequest {
            witness: Vec::new(),
            state_transition: transition.serialize_to_bytes().unwrap(),
        },
        before,
        after,
        owner_balance: owner.balance(),
    }
}

/// What a node answers the wait for a refusal its signer paid for with: the error, the
/// receipt of the transition in the block that refused it, and the state of its keys before
/// and after that block.
fn refusal_response(
    after: TransitionBlockState,
    before: (Proof, ResponseMetadata),
) -> WaitForStateTransitionResultResponse {
    refusal_response_with_code(after, before, REFUSAL_CODE)
}

/// [`refusal_response`] reporting the refusal with `code`, the code its receipt holds.
fn refusal_response_with_code(
    after: TransitionBlockState,
    before: (Proof, ResponseMetadata),
    code: u32,
) -> WaitForStateTransitionResultResponse {
    let (proof, metadata, receipt) = after;
    WaitForStateTransitionResultResponse {
        version: Some(Version::V1(WaitForStateTransitionResultResponseV1 {
            result: Some(WaitV1Result::Error(WaitError {
                code,
                ..Default::default()
            })),
            metadata: None,
            state_before_block: Some(StateBeforeBlock {
                proof: Some(before.0),
                metadata: Some(before.1),
            }),
            transaction_receipt: Some(receipt),
            state_after_block: Some(StateAfterBlock {
                proof: Some(proof),
                metadata: Some(metadata),
            }),
        })),
    }
}

/// The version 1 answer `response` is.
fn refusal_parts(
    response: &mut WaitForStateTransitionResultResponse,
) -> &mut WaitForStateTransitionResultResponseV1 {
    let Some(Version::V1(wait)) = &mut response.version else {
        unreachable!()
    };
    wait
}

/// Verifies the receipt of `response` over the bytes submitted, as a client does first.
fn inclusion_of(
    request: &BroadcastStateTransitionRequest,
    response: &WaitForStateTransitionResultResponse,
) -> Result<Option<VerifiedTransactionReceipt>, Box<drive_proof_verifier::Error>> {
    verify_wait_inclusion(&request.state_transition, response, &Provider).map_err(Box::new)
}

/// Reads the pair of `response` beside `inclusion`.
fn read_refusal_beside(
    request: BroadcastStateTransitionRequest,
    response: WaitForStateTransitionResultResponse,
    inclusion: Option<VerifiedTransactionReceipt>,
) -> Result<StateTransitionRefusalAroundBlock, Box<drive_proof_verifier::Error>> {
    verify_state_transition_refusal_around_verified_inclusion(
        request,
        response,
        inclusion,
        &Provider,
        PlatformVersion::latest(),
    )
    .map_err(Box::new)
}

/// Verifies the receipt of `response` and reads its pair beside it, as a client does.
fn verify_refusal(
    request: BroadcastStateTransitionRequest,
    response: WaitForStateTransitionResultResponse,
) -> Result<StateTransitionRefusalAroundBlock, Box<drive_proof_verifier::Error>> {
    let inclusion = inclusion_of(&request, &response)?;
    read_refusal_beside(request, response, inclusion)
}

/// The receipt of the fixture's untouched answer, verified: what a caller holds when it
/// hands the reader an answer.
fn verified_refusal_receipt(fixture: &RefusalFixture) -> VerifiedTransactionReceipt {
    inclusion_of(
        &fixture.request,
        &refusal_response(fixture.after.clone(), fixture.before.clone()),
    )
    .expect("expected the receipt to verify")
    .expect("expected the answer to carry the receipt")
}

/// Whether `error` is the block proof error `expected`.
fn is_block_proof_error(error: &drive_proof_verifier::Error, expected: &BlockProofError) -> bool {
    matches!(error, drive_proof_verifier::Error::InvalidBlockProof(found) if found == expected)
}

/// The owner's balance and the entries one side of a refusal's pair holds.
fn update_state(side: &drive_proof_verifier::StateBeforeBlock) -> (Option<u64>, &Vec<StateEntry>) {
    let StateTransitionProofResult::VerifiedStateEntries(entries) = &side.state else {
        panic!("expected entries, got {:?}", side.state);
    };
    (side.owner_balance, entries)
}

#[test]
fn should_verify_the_state_before_and_after_the_block_of_a_refusal_its_signer_paid_for() {
    let fixture = refusal_fixture();

    let verified = verify_refusal(
        fixture.request,
        refusal_response(fixture.after, fixture.before),
    )
    .expect("expected both sides to verify beside the receipt");

    let RefusalStateVerification::Verified(pair) = &verified.state_around_block else {
        panic!(
            "expected the state around the block, got {:?}",
            verified.state_around_block
        );
    };
    let RefusalStateAroundBlock { before, after } = pair.as_ref();

    // Each side is of its own block, the two follow one another, and the receipt is of the
    // later one, with the code of the refusal
    assert_eq!(before.metadata.height, BLOCK_HEIGHT - 1);
    assert_eq!(after.metadata.height, BLOCK_HEIGHT);
    let receipt = verified.receipt.expect("the receipt is handed back");
    assert_eq!(receipt.height, BLOCK_HEIGHT);
    assert_eq!(receipt.block_time_ms, after.metadata.time_ms);
    assert_eq!((receipt.code, receipt.gas_used), (REFUSAL_CODE, GAS_USED));

    // The two states differ by the fee, and by nothing the update asked for: its revision
    // stands, and the key it names is on neither side
    let (balance_before, entries_before) = update_state(before);
    let (balance_after, entries_after) = update_state(after);
    assert_eq!(balance_before, Some(fixture.owner_balance));
    assert_eq!(balance_after, Some(fixture.owner_balance - REFUSAL_FEE));
    assert_eq!(entries_before, entries_after);
    assert_eq!(entries_before.len(), 2);
    assert_eq!(
        entries_before
            .iter()
            .filter(|entry| matches!(entry.state, EntryState::Absent))
            .count(),
        1,
        "{entries_before:?}"
    );
}

#[test]
fn should_refuse_the_pair_of_a_refusal_without_the_receipt_of_that_block() {
    let fixture = refusal_fixture();
    let inclusion = verified_refusal_receipt(&fixture);
    let whole = refusal_response(fixture.after.clone(), fixture.before.clone());
    let mut without_receipt = whole.clone();
    refusal_parts(&mut without_receipt).transaction_receipt = None;

    // As a client reads it, the answer without a receipt is refused before its pair is read
    let error = verify_refusal(fixture.request.clone(), without_receipt.clone())
        .expect_err("a pair says nothing of the transition without its receipt");
    assert!(
        is_block_proof_error(&error, &BlockProofError::StateBeforeBlockWithoutReceipt),
        "{error:?}"
    );

    // And the reader refuses it on its own: handed no receipt, or an answer that carries none
    for (response, inclusion) in [(whole, None), (without_receipt, Some(inclusion))] {
        let error = read_refusal_beside(fixture.request.clone(), response, inclusion)
            .expect_err("a pair says nothing of the transition without its receipt");
        assert!(
            is_block_proof_error(&error, &BlockProofError::StateBeforeBlockWithoutReceipt),
            "{error:?}"
        );
    }
}

/// A node that names another block of the same height as the refusal's, one following another
/// block and signed by the same quorum, does not get the pair accepted as that block's change.
#[test]
fn should_refuse_the_pair_of_a_refusal_beside_the_receipt_of_another_block() {
    let fixture = refusal_fixture();
    let inclusion = verified_refusal_receipt(&fixture);
    let mut response = refusal_response(fixture.after.clone(), fixture.before.clone());
    let receipt = refusal_parts(&mut response)
        .transaction_receipt
        .as_mut()
        .unwrap();
    let block = receipt.block_proof.take().unwrap();
    let mut header = block.header.clone().unwrap();
    header.last_block_id = Some(earlier_block_id(BLOCK_HEIGHT + 100));
    let block_id = BlockId {
        hash: header_hash(&header).to_vec(),
        state_id: state_id_hash(&header).unwrap().to_vec(),
        ..block.block_id.clone().unwrap()
    };
    receipt.block_proof = Some(sign_block(
        TenderdashBlockProof {
            header: Some(header),
            block_id: Some(block_id),
            ..block
        },
        &TEST_QUORUM,
    ));
    let of_another_block = BlockProofError::ReceiptBlockMismatch {
        height: BLOCK_HEIGHT,
    };

    // The receipt verifies, of a block the quorum signed, and is still not the pair's block
    let error = verify_refusal(fixture.request.clone(), response.clone())
        .expect_err("expected the receipt of another block to be refused");
    assert!(is_block_proof_error(&error, &of_another_block), "{error:?}");

    // The reader refuses it on its own, whatever receipt its caller verified
    let error = read_refusal_beside(fixture.request.clone(), response, Some(inclusion.clone()))
        .expect_err("expected the receipt of another block to be refused");
    assert!(is_block_proof_error(&error, &of_another_block), "{error:?}");

    // A state before the block that is of another block than the receipt's follows: the
    // proof of the refusal's own block, said to be of the block before
    let mislabelled = (fixture.after.0.clone(), fixture.before.1.clone());
    let error = read_refusal_beside(
        fixture.request,
        refusal_response(fixture.after, mislabelled),
        Some(inclusion),
    )
    .expect_err("expected the state before another block to be refused");
    assert!(
        is_block_proof_error(
            &error,
            &BlockProofError::ReceiptPreviousBlockMismatch {
                height: BLOCK_HEIGHT
            }
        ),
        "{error:?}"
    );
}

/// A transition whose receipt says it executed was not refused, whatever the answer's error
/// says: its pair is not read as a refusal's.
#[test]
fn should_refuse_the_pair_of_a_refusal_beside_a_receipt_with_code_0() {
    // The same update in a block that holds it with code 0
    let fixture = refusal_fixture_with(0, PlatformVersion::latest().protocol_version);
    let response = refusal_response(fixture.after.clone(), fixture.before.clone());
    let executed = BlockProofError::ReceiptResultMismatch { code: 0 };

    // As a client reads it, the answer's error contradicts the proved code
    let error = verify_refusal(fixture.request.clone(), response.clone()).expect_err(
        "expected an answer that reports a refusal of an executed transition to be refused",
    );
    assert!(is_block_proof_error(&error, &executed), "{error:?}");

    // The reader refuses a receipt with code 0 on its own. The receipt is the one the block
    // proves, read from the answer a node gives for an execution.
    let (proof, metadata, receipt) = fixture.after;
    let inclusion = inclusion_of(
        &fixture.request,
        &WaitForStateTransitionResultResponse {
            version: Some(Version::V1(WaitForStateTransitionResultResponseV1 {
                result: Some(WaitV1Result::Proof(proof)),
                metadata: Some(metadata),
                state_before_block: None,
                transaction_receipt: Some(receipt),
                state_after_block: None,
            })),
        },
    )
    .expect("expected the receipt of the execution to verify")
    .expect("expected the answer to carry the receipt");
    assert_eq!(inclusion.code, 0);

    let error = read_refusal_beside(fixture.request, response, Some(inclusion))
        .expect_err("expected a receipt with code 0 to be refused");
    assert!(is_block_proof_error(&error, &executed), "{error:?}");
}

#[test]
fn should_refuse_one_side_of_the_pair_of_a_refusal_without_the_other() {
    let fixture = refusal_fixture();
    let inclusion = verified_refusal_receipt(&fixture);
    let whole = refusal_response(fixture.after.clone(), fixture.before.clone());

    let mut only_before = whole.clone();
    refusal_parts(&mut only_before).state_after_block = None;
    let mut only_after = whole.clone();
    refusal_parts(&mut only_after).state_before_block = None;
    // The pair beside a proof: a success has the state after its block as its own proof
    let mut beside_a_proof = whole;
    let wait = refusal_parts(&mut beside_a_proof);
    wait.result = Some(WaitV1Result::Proof(fixture.after.0.clone()));
    wait.metadata = Some(fixture.after.1.clone());

    for (case, response) in [
        ("only the state before", only_before),
        ("only the state after", only_after),
        ("beside a proof", beside_a_proof),
    ] {
        let error = verify_refusal(fixture.request.clone(), response.clone())
            .expect_err("expected an incomplete pair to be refused");
        assert!(
            is_block_proof_error(&error, &BlockProofError::RefusalStateIncomplete),
            "{case}: {error:?}"
        );

        let error = read_refusal_beside(fixture.request.clone(), response, Some(inclusion.clone()))
            .expect_err("expected an incomplete pair to be refused");
        assert!(
            is_block_proof_error(&error, &BlockProofError::RefusalStateIncomplete),
            "{case}: {error:?}"
        );
    }
}

#[test]
fn should_refuse_the_pair_of_a_refusal_with_a_side_its_block_did_not_sign() {
    let fixture = refusal_fixture();
    let not_signed = |error: &drive_proof_verifier::Error| {
        matches!(
            error,
            drive_proof_verifier::Error::InvalidSignature { .. }
                | drive_proof_verifier::Error::SignatureVerificationError { .. }
        )
    };

    // The proof of the state after the block, passed off as the state the block before left:
    // the signature of the block before is over another root
    let passed_off_before = (
        Proof {
            grovedb_proof: fixture.after.0.grovedb_proof.clone(),
            ..fixture.before.0.clone()
        },
        fixture.before.1.clone(),
    );
    let error = verify_refusal(
        fixture.request.clone(),
        refusal_response(fixture.after.clone(), passed_off_before),
    )
    .expect_err("expected the state before the block to be refused");
    assert!(not_signed(&error), "{error:?}");

    // And the other way round: the state before the block, passed off as the state the
    // refusal's block left, hiding the fee. The first side verifies and the pair still fails
    // as a whole.
    let passed_off_after = (
        Proof {
            grovedb_proof: fixture.before.0.grovedb_proof.clone(),
            ..fixture.after.0.clone()
        },
        fixture.after.1.clone(),
        fixture.after.2.clone(),
    );
    let error = verify_refusal(
        fixture.request,
        refusal_response(passed_off_after, fixture.before),
    )
    .expect_err("expected the state after the block to be refused");
    assert!(not_signed(&error), "{error:?}");
}

#[test]
fn should_not_read_the_pair_of_a_refusal_that_a_node_at_protocol_version_15_signed() {
    // A node proves the state around a block from protocol version 16 on. A side one at an
    // earlier version is said to have made is not read, and then neither is the other
    let fixture = refusal_fixture_with(REFUSAL_CODE, 15);

    let verified = verify_refusal(
        fixture.request,
        refusal_response(fixture.after, fixture.before),
    )
    .expect("expected the answer to be read without its pair");

    assert_eq!(
        verified.state_around_block,
        RefusalStateVerification::NotReadable
    );
    assert_eq!(
        verified.receipt.map(|receipt| receipt.code),
        Some(REFUSAL_CODE)
    );
}

#[test]
fn should_read_a_refusal_without_a_pair_as_carrying_none() {
    let fixture = refusal_fixture();
    let mut response = refusal_response(fixture.after, fixture.before);
    let wait = refusal_parts(&mut response);
    wait.state_before_block = None;
    wait.state_after_block = None;

    // With its receipt, which stands on its own
    let verified = verify_refusal(fixture.request.clone(), response.clone())
        .expect("expected a refusal without a pair to be read");
    assert_eq!(
        verified.state_around_block,
        RefusalStateVerification::NotInResponse
    );
    assert_eq!(
        verified.receipt.map(|receipt| receipt.code),
        Some(REFUSAL_CODE)
    );

    // And without one
    refusal_parts(&mut response).transaction_receipt = None;
    let verified = verify_refusal(fixture.request, response)
        .expect("expected a refusal without a pair or a receipt to be read");
    assert_eq!(
        verified,
        StateTransitionRefusalAroundBlock {
            state_around_block: RefusalStateVerification::NotInResponse,
            receipt: None,
        }
    );
}

/// Knows one contract and the test quorum's key.
struct ContractProvider(Arc<DataContract>);
impl ContextProvider for ContractProvider {
    fn get_data_contract(
        &self,
        id: &Identifier,
        _: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        Ok((*id == self.0.id()).then(|| self.0.clone()))
    }
    fn get_token_configuration(
        &self,
        id: &Identifier,
    ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
        Provider.get_token_configuration(id)
    }
    fn get_quorum_public_key(
        &self,
        kind: u32,
        hash: [u8; 32],
        core_chain_locked_height: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        Provider.get_quorum_public_key(kind, hash, core_chain_locked_height)
    }
    fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
        Provider.get_platform_activation_height()
    }
}

/// A create of a note by an owner with a balance, the document it writes, and the proofs of
/// its keys before and after a block that applies it, each signed for its own block.
struct NoteFixture {
    provider: ContractProvider,
    request: BroadcastStateTransitionRequest,
    before: (Proof, ResponseMetadata),
    after: TransitionBlockState,
    document: Document,
    owner_balance: u64,
}

/// The fixture, with the block before the create's signed as of `before_protocol_version`: the
/// version of the node that is said to have proved the state before the create.
fn note_fixture(before_protocol_version: u32) -> NoteFixture {
    let platform_version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let contract = Arc::new(
        DataContract::from_json(
            json!({
                "$formatVersion": "1",
                "id": Identifier::from([0x72; 32]).to_string(Encoding::Base58),
                "ownerId": Identifier::from([0x73; 32]).to_string(Encoding::Base58),
                "version": 1,
                "config": { "$formatVersion": "1" },
                "documentSchemas": {
                    "note": {
                        "type": "object",
                        "properties": {
                            "text": { "type": "string", "position": 0, "maxLength": 50 }
                        },
                        "additionalProperties": false
                    }
                }
            }),
            true,
            platform_version,
        )
        .expect("expected the contract to register"),
    );
    drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            None,
            None,
            platform_version,
        )
        .expect("expected to store the contract");
    let owner = Identity::random_identity(3, Some(7), platform_version).unwrap();
    drive
        .add_new_identity(
            owner.clone(),
            false,
            &BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .unwrap();

    let create = DocumentCreateTransition::V0(DocumentCreateTransitionV0 {
        base: DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
            id: Identifier::from([8; 32]),
            identity_contract_nonce: 1,
            document_type_name: "note".to_string(),
            data_contract_id: contract.id(),
        }),
        entropy: [8; 32],
        data: BTreeMap::from([("text".to_string(), Value::Text("a note".to_string()))]),
        prefunded_voting_balance: None,
    });
    let transition = StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: owner.id(),
        transitions: vec![BatchedTransition::Document(DocumentTransition::Create(
            create.clone(),
        ))],
        ..Default::default()
    }));

    // The state the block before the create's left, proved by this build and signed as of
    // `before_protocol_version`: a node at an earlier version cannot serve this contract
    let (mut before_proof, _) = signed_proof_at(
        &drive,
        &transition,
        BLOCK_HEIGHT - 1,
        platform_version,
        &TEST_QUORUM,
    );
    let before_metadata = metadata_at(
        BLOCK_HEIGHT - 1,
        before_protocol_version,
        TEST_QUORUM.core_chain_locked_height,
    );
    let root_before = drive
        .grove
        .root_hash(None, &platform_version.drive.grove_version)
        .unwrap()
        .unwrap();
    before_proof = signed_before_transition_block(
        before_proof.grovedb_proof,
        &before_metadata,
        root_before,
        &TEST_QUORUM,
    );
    let before = (before_proof, before_metadata);

    // What the create's block does: the document, as the block that executes the create
    // writes it
    let block_info = BlockInfo {
        time_ms: metadata_at(BLOCK_HEIGHT, 0, 0).time_ms,
        height: BLOCK_HEIGHT,
        core_height: TEST_QUORUM.core_chain_locked_height,
        epoch: Default::default(),
    };
    let note = contract.document_type_for_name("note").unwrap();
    let document = Document::try_from_create_transition(
        &create,
        owner.id(),
        &block_info,
        &contract,
        &note,
        platform_version,
    )
    .unwrap();
    drive
        .add_document_for_contract(
            DocumentAndContractInfo {
                owned_document_info: OwnedDocumentInfo {
                    document_info: DocumentRefInfo((&document, None)),
                    owner_id: None,
                },
                contract: &contract,
                document_type: note,
            },
            false,
            block_info,
            true,
            None,
            platform_version,
        )
        .expect("expected to insert the note");

    // The state the create's block left
    let after = transition_block_state(&drive, &transition, &TEST_QUORUM);

    NoteFixture {
        provider: ContractProvider(contract),
        request: BroadcastStateTransitionRequest {
            witness: Vec::new(),
            state_transition: transition.serialize_to_bytes().unwrap(),
        },
        before,
        after,
        document,
        owner_balance: owner.balance(),
    }
}

#[test]
fn should_verify_a_document_as_absent_before_the_block_that_creates_it() {
    let fixture = note_fixture(PlatformVersion::latest().protocol_version);

    let verified = verify_with(
        &fixture.provider,
        fixture.request,
        response(fixture.after, Some(fixture.before)),
    )
    .expect("expected both proofs to verify");

    // After the block: the document the create describes
    let StateTransitionProofResult::VerifiedDocuments(documents) = verified.outcome.result() else {
        panic!(
            "expected the created document, got {:?}",
            verified.outcome.result()
        );
    };
    assert_eq!(
        documents.get(&fixture.document.id()),
        Some(&Some(fixture.document.clone()))
    );

    // Before it: no such document, and the owner's balance
    let StateBeforeBlockVerification::Verified(before) = &verified.state_before_block else {
        panic!(
            "expected the state before the block, got {:?}",
            verified.state_before_block
        );
    };
    assert_eq!(before.metadata.height, BLOCK_HEIGHT - 1);
    assert_eq!(before.owner_balance, Some(fixture.owner_balance));
    let StateTransitionProofResult::VerifiedBatchFinalState(state) = &before.state else {
        panic!("expected the keys of a batch, got {:?}", before.state);
    };
    assert_eq!(state.items.len(), 1);
    assert_eq!(
        state.items[0].entries,
        vec![StateEntry {
            key: StateKey::Document {
                contract_id: fixture.provider.0.id(),
                document_type: "note".to_string(),
                document_id: fixture.document.id(),
                contested: false,
            },
            state: EntryState::Absent,
        }]
    );
}

#[test]
fn should_not_read_the_state_before_a_batch_that_a_node_at_protocol_version_15_signed() {
    // A node at protocol version 15 proves no state before a block. A proof it is said to
    // have made of a batch is not read, and the response's own proof is still verified
    let fixture = note_fixture(15);

    let verified = verify_with(
        &fixture.provider,
        fixture.request,
        response(fixture.after, Some(fixture.before)),
    )
    .expect("expected the response's own proof to verify");

    assert!(matches!(
        verified.state_before_block,
        StateBeforeBlockVerification::NotReadable
    ));
}

#[test]
fn should_not_read_the_state_before_a_batch_that_a_node_newer_than_this_build_signed() {
    // Its keys may be kept elsewhere at a version this build does not know, where reading
    // them with this build's tables could report as absent what is only moved
    let fixture = note_fixture(NEWER_PROTOCOL_VERSION);

    let verified = verify_with(
        &fixture.provider,
        fixture.request,
        response(fixture.after, Some(fixture.before)),
    )
    .expect("expected the response's own proof to verify");

    assert!(matches!(
        verified.state_before_block,
        StateBeforeBlockVerification::NotReadable
    ));
}

#[test]
fn should_refuse_a_state_before_a_batch_that_holds_the_state_after_it() {
    // The proof of the state after the block, signed for the block before it: the document is
    // there, where the block before the create's holds none. The signature is over another
    // root than the one this proof verifies to.
    let fixture = note_fixture(PlatformVersion::latest().protocol_version);
    let mut forged = fixture.before.clone();
    forged.0.grovedb_proof = fixture.after.0.grovedb_proof.clone();

    let result = verify_with(
        &fixture.provider,
        fixture.request,
        response(fixture.after, Some(forged)),
    );

    assert!(result.is_err(), "{result:?}");
}

/// The result code of the refused batch's refusal: a create that breaks a unique index, which
/// a block refuses after its signer paid (`DuplicateUniqueIndexError`).
const DUPLICATE_UNIQUE_INDEX_CODE: u32 = 40_105;

/// A batch that creates a handle whose name another handle holds already, the proofs of its keys
/// before and after the block that refuses it and takes the fee, each signed for its own block,
/// and the balance its owner started with.
struct RefusedBatchFixture {
    provider: ContractProvider,
    request: BroadcastStateTransitionRequest,
    before: (Proof, ResponseMetadata),
    after: TransitionBlockState,
    refused_document_id: Identifier,
    owner_balance: u64,
}

fn refused_batch_fixture() -> RefusedBatchFixture {
    let platform_version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let contract = Arc::new(
        DataContract::from_json(
            json!({
                "$formatVersion": "1",
                "id": Identifier::from([0x74; 32]).to_string(Encoding::Base58),
                "ownerId": Identifier::from([0x75; 32]).to_string(Encoding::Base58),
                "version": 1,
                "config": { "$formatVersion": "1" },
                "documentSchemas": {
                    "handle": {
                        "type": "object",
                        "properties": {
                            "name": { "type": "string", "position": 0, "maxLength": 20 }
                        },
                        "required": ["name"],
                        "indices": [
                            { "name": "name", "properties": [{ "name": "asc" }], "unique": true }
                        ],
                        "additionalProperties": false
                    }
                }
            }),
            true,
            platform_version,
        )
        .expect("expected the contract to register"),
    );
    drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            None,
            None,
            platform_version,
        )
        .expect("expected to store the contract");
    let owner = Identity::random_identity(3, Some(13), platform_version).unwrap();
    drive
        .add_new_identity(
            owner.clone(),
            false,
            &BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .unwrap();
    let handle = contract.document_type_for_name("handle").unwrap();
    let create_named = |id: u8, nonce| {
        DocumentCreateTransition::V0(DocumentCreateTransitionV0 {
            base: DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
                id: Identifier::from([id; 32]),
                identity_contract_nonce: nonce,
                document_type_name: "handle".to_string(),
                data_contract_id: contract.id(),
            }),
            entropy: [id; 32],
            data: BTreeMap::from([("name".to_string(), Value::Text("taken".to_string()))]),
            prefunded_voting_balance: None,
        })
    };

    // A handle named "taken", written by an earlier block
    let earlier = BlockInfo {
        height: BLOCK_HEIGHT - 5,
        ..Default::default()
    };
    let existing = Document::try_from_create_transition(
        &create_named(9, 1),
        owner.id(),
        &earlier,
        &contract,
        &handle,
        platform_version,
    )
    .unwrap();
    drive
        .add_document_for_contract(
            DocumentAndContractInfo {
                owned_document_info: OwnedDocumentInfo {
                    document_info: DocumentRefInfo((&existing, None)),
                    owner_id: None,
                },
                contract: &contract,
                document_type: handle,
            },
            false,
            earlier,
            true,
            None,
            platform_version,
        )
        .expect("expected to insert the existing handle");

    // A second handle with the same name: the block refuses it after its signer paid
    let refused = create_named(8, 2);
    let refused_document_id = Identifier::from([8; 32]);
    let transition = StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: owner.id(),
        transitions: vec![BatchedTransition::Document(DocumentTransition::Create(
            refused,
        ))],
        ..Default::default()
    }));

    // The state the block before the refusal's left
    let before = signed_proof_at(
        &drive,
        &transition,
        BLOCK_HEIGHT - 1,
        platform_version,
        &TEST_QUORUM,
    );

    // What the block that refuses the batch does to its keys: it takes the fee and spends the
    // nonce, and writes no document
    drive
        .remove_from_identity_balance(
            owner.id().to_buffer(),
            REFUSAL_FEE,
            &BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .unwrap();
    drive
        .merge_identity_contract_nonce(
            owner.id().to_buffer(),
            contract.id().to_buffer(),
            2,
            &BlockInfo::default(),
            true,
            None,
            &mut vec![],
            platform_version,
        )
        .unwrap();

    // The state the refusal's block left
    let after = transition_block_state_with_code(
        &drive,
        &transition,
        &TEST_QUORUM,
        DUPLICATE_UNIQUE_INDEX_CODE,
    );

    RefusedBatchFixture {
        provider: ContractProvider(contract),
        request: BroadcastStateTransitionRequest {
            witness: Vec::new(),
            state_transition: transition.serialize_to_bytes().unwrap(),
        },
        before,
        after,
        refused_document_id,
        owner_balance: owner.balance(),
    }
}

/// A refused batch's pair, read by the reader a client uses with no stub: both sides of the
/// block that refused it, each read with the batch reader against its own block's signature,
/// the later one the state the refusal's own block left. The refused handle is absent on both
/// sides, and the owner's balance differs by the fee.
#[test]
fn should_verify_the_state_before_and_after_the_block_of_a_refused_batch() {
    let fixture = refused_batch_fixture();
    let response =
        refusal_response_with_code(fixture.after, fixture.before, DUPLICATE_UNIQUE_INDEX_CODE);
    let inclusion = inclusion_of(&fixture.request, &response)
        .expect("expected the receipt to verify")
        .expect("expected the answer to carry the receipt");
    assert_eq!(inclusion.code, DUPLICATE_UNIQUE_INDEX_CODE);

    let verified = verify_state_transition_refusal_around_verified_inclusion(
        fixture.request,
        response,
        Some(inclusion),
        &fixture.provider,
        PlatformVersion::latest(),
    )
    .expect("expected both sides to verify beside the receipt");

    let RefusalStateVerification::Verified(pair) = &verified.state_around_block else {
        panic!(
            "expected the state around the block, got {:?}",
            verified.state_around_block
        );
    };
    let RefusalStateAroundBlock { before, after } = pair.as_ref();
    assert_eq!(before.metadata.height, BLOCK_HEIGHT - 1);
    assert_eq!(after.metadata.height, BLOCK_HEIGHT);
    assert_eq!(before.owner_balance, Some(fixture.owner_balance));
    assert_eq!(
        after.owner_balance,
        Some(fixture.owner_balance - REFUSAL_FEE)
    );
    let refused_handle = vec![StateEntry {
        key: StateKey::Document {
            contract_id: fixture.provider.0.id(),
            document_type: "handle".to_string(),
            document_id: fixture.refused_document_id,
            contested: false,
        },
        state: EntryState::Absent,
    }];
    for (side, state) in [("before", before), ("after", after)] {
        let StateTransitionProofResult::VerifiedBatchFinalState(batch) = &state.state else {
            panic!(
                "expected the keys of a batch {side} the block, got {:?}",
                state.state
            );
        };
        assert_eq!(batch.items.len(), 1, "{side}");
        assert_eq!(batch.items[0].entries, refused_handle, "{side}");
    }
}

/// Stores what an address holds.
fn fund(drive: &Drive, address: PlatformAddress, nonce: u32, balance: u64) {
    let platform_version = PlatformVersion::latest();
    let mut operations = vec![];
    drive
        .set_balance_to_address(
            address,
            nonce,
            balance,
            &mut None,
            &mut operations,
            platform_version,
        )
        .expect("expected the balance operations");
    drive
        .apply_batch_low_level_drive_operations(
            None,
            None,
            operations,
            &mut vec![],
            &platform_version.drive,
        )
        .expect("expected to store the balance");
}

const SENDER: PlatformAddress = PlatformAddress::P2pkh([0x31; 20]);
const RECIPIENT: PlatformAddress = PlatformAddress::P2pkh([0x32; 20]);

/// A transfer of 600 credits from an address that holds 1,000 to a new one, with the proofs of
/// both addresses before and after a block that applies it, each signed for its own block. The
/// block before the transfer's is signed as of `before_protocol_version`.
fn address_transfer_pair(
    before_protocol_version: u32,
) -> (
    BroadcastStateTransitionRequest,
    (Proof, ResponseMetadata),
    TransitionBlockState,
) {
    let platform_version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    fund(&drive, SENDER, 3, 1000);
    let transition: StateTransition =
        AddressFundsTransferTransition::V0(AddressFundsTransferTransitionV0 {
            inputs: BTreeMap::from([(SENDER, (4, 600))]),
            outputs: BTreeMap::from([(RECIPIENT, 600)]),
            ..Default::default()
        })
        .into();

    // The state the block before the transfer's left, proved by this build and signed as of
    // `before_protocol_version`
    let (before_proof, _) = signed_proof_at(
        &drive,
        &transition,
        BLOCK_HEIGHT - 1,
        platform_version,
        &TEST_QUORUM,
    );
    let before_metadata = metadata_at(
        BLOCK_HEIGHT - 1,
        before_protocol_version,
        TEST_QUORUM.core_chain_locked_height,
    );
    let root_before = drive
        .grove
        .root_hash(None, &platform_version.drive.grove_version)
        .unwrap()
        .unwrap();
    let before_proof = signed_before_transition_block(
        before_proof.grovedb_proof,
        &before_metadata,
        root_before,
        &TEST_QUORUM,
    );

    // What the transfer's block does
    fund(&drive, SENDER, 4, 400);
    fund(&drive, RECIPIENT, 0, 600);
    let after = transition_block_state(&drive, &transition, &TEST_QUORUM);

    (
        BroadcastStateTransitionRequest {
            witness: Vec::new(),
            state_transition: transition.serialize_to_bytes().unwrap(),
        },
        (before_proof, before_metadata),
        after,
    )
}

#[test]
fn should_verify_the_funds_of_two_addresses_before_and_after_the_block_of_a_transfer() {
    let (request, before, after) =
        address_transfer_pair(PlatformVersion::latest().protocol_version);

    let verified =
        verify(request, response(after, Some(before))).expect("expected both proofs to verify");

    // The state after the block, as the response's own proof always gave it
    let StateTransitionProofResult::VerifiedAddressInfos(after) = verified.outcome.result() else {
        panic!(
            "expected address infos, got {:?}",
            verified.outcome.result()
        );
    };
    assert_eq!(after.get(&SENDER), Some(&Some((4, 400))));
    assert_eq!(after.get(&RECIPIENT), Some(&Some((0, 600))));

    // And the state before it, as entries
    let StateBeforeBlockVerification::Verified(before) = &verified.state_before_block else {
        panic!(
            "expected the state before the block, got {:?}",
            verified.state_before_block
        );
    };
    assert_eq!(before.metadata.height, BLOCK_HEIGHT - 1);
    assert_eq!(before.owner_balance, None);
    let StateTransitionProofResult::VerifiedStateEntries(entries) = &before.state else {
        panic!("expected entries, got {:?}", before.state);
    };
    assert_eq!(
        entries,
        &vec![
            StateEntry {
                key: StateKey::AddressBalance { address: SENDER },
                state: EntryState::Value(StateValue::AddressFunds {
                    nonce: 3,
                    balance: 1000,
                }),
            },
            StateEntry {
                key: StateKey::AddressBalance { address: RECIPIENT },
                state: EntryState::Absent,
            },
        ]
    );
}

#[test]
fn should_not_read_the_funds_before_a_transfer_that_a_node_newer_than_this_build_signed() {
    // A newer node may keep what an address holds elsewhere, where reading it with this
    // build's tables could report as absent what is only moved. The response's own proof is
    // still verified
    let (request, before, after) = address_transfer_pair(NEWER_PROTOCOL_VERSION);

    let verified = verify(request, response(after, Some(before)))
        .expect("expected the response's own proof to verify");

    assert!(matches!(
        verified.state_before_block,
        StateBeforeBlockVerification::NotReadable
    ));
}

/// What the owner pot of the fixture below holds before the block that pays it out.
const OWNER_POT: u64 = 900;

/// An owner's claim of the whole owner pot of a contract, the proofs of its keys before and
/// after a block that pays the pot out and then adds fee shares to the contract, each signed
/// for its own block, and the contract as it was before that block and as the block left it.
struct OwnerPotClaimFixture {
    request: BroadcastStateTransitionRequest,
    before: (Proof, ResponseMetadata),
    after: TransitionBlockState,
    contract_before_update: Arc<DataContract>,
    contract_after_update: Arc<DataContract>,
    owner_id: Identifier,
    owner_balance_before: u64,
    last_claim: ContractFeePotLastClaim,
}

fn owner_pot_claim_fixture() -> OwnerPotClaimFixture {
    let platform_version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let owner = Identity::random_identity(3, Some(11), platform_version).unwrap();
    drive
        .add_new_identity(
            owner.clone(),
            false,
            &BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .unwrap();
    let contract_before_update = DataContract::from_json(
        json!({
            "$formatVersion": "1",
            "id": Identifier::from([0x74; 32]).to_string(Encoding::Base58),
            "ownerId": owner.id().to_string(Encoding::Base58),
            "version": 1,
            "config": { "$formatVersion": "1" },
            "documentSchemas": {
                "note": {
                    "type": "object",
                    "properties": {
                        "text": { "type": "string", "position": 0, "maxLength": 50 }
                    },
                    "additionalProperties": false
                }
            }
        }),
        true,
        platform_version,
    )
    .expect("expected the contract to register");
    let store = |contract: &DataContract| {
        drive
            .apply_contract(
                contract,
                BlockInfo::default(),
                true,
                None,
                None,
                platform_version,
            )
            .expect("expected to store the contract")
    };
    let apply = |operations: Vec<DriveOperation>| {
        drive
            .apply_drive_operations(
                operations,
                true,
                &BlockInfo::default(),
                None,
                platform_version,
            )
            .expect("expected to apply the operations")
    };
    store(&contract_before_update);
    let contract_id = contract_before_update.id();
    // The owner parts of the contract's action fees, as they collect in its owner pot
    apply(vec![DriveOperation::ContractFeePotOperation(
        ContractFeePotOperationType::AddToPot {
            contract_id,
            pot: ContractFeePot::Owner,
            amount: OWNER_POT,
        },
    )]);

    let transition: StateTransition =
        ContractFeeClaimTransition::V0(ContractFeeClaimTransitionV0 {
            owner_id: owner.id(),
            data_contract_id: contract_id,
            identity_contract_nonce: 1,
            pot: ContractFeePot::Owner,
            ..Default::default()
        })
        .into();

    // The state the block before the claim's left: the pot, and no fee shares
    let before = signed_proof_at(
        &drive,
        &transition,
        BLOCK_HEIGHT - 1,
        platform_version,
        &TEST_QUORUM,
    );

    // What the block does. First the claim: the whole pot to the owner, and the pot's last
    // claim
    let last_claim = ContractFeePotLastClaim {
        epoch_index: 0,
        time_ms: metadata_at(BLOCK_HEIGHT, 0, 0).time_ms,
        claimant_id: owner.id(),
    };
    apply(vec![
        DriveOperation::ContractFeePotOperation(ContractFeePotOperationType::DeductFromPot {
            contract_id,
            pot: ContractFeePot::Owner,
            amount: OWNER_POT,
        }),
        DriveOperation::IdentityOperation(IdentityOperationType::AddToIdentityBalance {
            identity_id: owner.id().to_buffer(),
            added_balance: OWNER_POT,
        }),
        DriveOperation::ContractFeePotOperation(ContractFeePotOperationType::SetLastClaim {
            contract_id,
            pot: ContractFeePot::Owner,
            last_claim,
        }),
    ]);
    // Then the update that declares fee shares for the first time, later in the same block
    let mut contract_after_update = contract_before_update.clone();
    contract_after_update.set_version(2);
    contract_after_update.set_config(contract_after_update.config().clone().with_fee_shares(Some(
        ContractFeeShares::V0(ContractFeeSharesV0 {
            total: 1_000_000,
            locked_until: None,
            allocations: vec![
                ContractFeeShareAllocation {
                    identity: owner.id(),
                    shares: 600_000,
                    release: None,
                },
                ContractFeeShareAllocation {
                    identity: Identifier::from([0x75; 32]),
                    shares: 400_000,
                    release: None,
                },
            ],
        }),
    )));
    store(&contract_after_update);

    // The state the block left
    let after = transition_block_state(&drive, &transition, &TEST_QUORUM);

    OwnerPotClaimFixture {
        request: BroadcastStateTransitionRequest {
            witness: Vec::new(),
            state_transition: transition.serialize_to_bytes().unwrap(),
        },
        before,
        after,
        contract_before_update: Arc::new(contract_before_update),
        contract_after_update: Arc::new(contract_after_update),
        owner_id: owner.id(),
        owner_balance_before: owner.balance(),
        last_claim,
    }
}

/// An update may add fee shares to a contract in the block that pays its owner pot out. The
/// state before that block is proved by a node that holds the contract without fee shares,
/// and the state after it by one that holds it with them, and a client reads the two with one
/// contract, whichever it has. The proofs of the claim are of the same keys all the same, so
/// the pair verifies with the contract from before the update and with the updated one.
#[test]
fn should_verify_both_sides_of_the_block_that_pays_an_owner_pot_out_and_then_adds_fee_shares() {
    let fixture = owner_pot_claim_fixture();
    let contract_id = fixture.contract_before_update.id();
    let owner_balance_after = fixture.owner_balance_before + OWNER_POT;

    for (known, contract) in [
        (
            "the contract from before the update",
            &fixture.contract_before_update,
        ),
        ("the updated contract", &fixture.contract_after_update),
    ] {
        let verified = verify_with(
            &ContractProvider(contract.clone()),
            fixture.request.clone(),
            response(fixture.after.clone(), Some(fixture.before.clone())),
        )
        .unwrap_or_else(|error| panic!("expected both proofs to verify with {known}: {error:?}"));

        // Before the block, with either contract: the owner's balance and the pot, and
        // neither a last claim of the pot, nor what was paid out, nor a holding.
        let StateBeforeBlockVerification::Verified(before) = &verified.state_before_block else {
            panic!(
                "expected the state before the block with {known}, got {:?}",
                verified.state_before_block
            );
        };
        assert_eq!(before.metadata.height, BLOCK_HEIGHT - 1);
        let StateTransitionProofResult::VerifiedStateEntries(entries) = &before.state else {
            panic!("expected the keys of a claim, got {:?}", before.state);
        };
        assert_eq!(entries.len(), 5, "{known}: {entries:?}");
        assert_eq!(
            entries
                .iter()
                .filter(|entry| entry.state == EntryState::Absent)
                .count(),
            3,
            "{known}: {entries:?}"
        );
        assert!(
            entries.contains(&StateEntry {
                key: StateKey::IdentityCreditBalance {
                    identity_id: fixture.owner_id,
                },
                state: EntryState::Value(StateValue::Credits(fixture.owner_balance_before)),
            }),
            "{known}: {entries:?}"
        );

        // After it: the affected state, never proof that the claim executed, which the
        // receipt is
        assert!(!verified.outcome.is_execution_proved());
        assert!(verified.receipt.is_some());
        let expected = if contract.config().fee_shares().is_some() {
            // The fee shares the block left, with the claim the owner made before them
            StateTransitionProofResult::VerifiedContractFeeShareClaim(ContractFeeShareClaimState {
                contract_id,
                claimant_id: fixture.owner_id,
                balance: owner_balance_after,
                holding: Some(ContractFeeShareHolding::new_allocated(600_000)),
                pot_credits: 0,
                paid_out: 0,
                owed: 0,
                last_claim: Some(fixture.last_claim),
            })
        } else {
            // The payout of the whole pot, whose last claim names the claimant and the block
            StateTransitionProofResult::VerifiedContractFeeClaim(
                contract_id,
                ContractFeePot::Owner,
                fixture.last_claim,
                0,
                BTreeMap::from([(fixture.owner_id, owner_balance_after)]),
            )
        };
        assert_eq!(verified.outcome.result(), &expected, "{known}");
    }
}

/// A holder's claim on a contract that gained its fee shares after the client fetched it: the
/// contract as the client holds it, from before the declaration, the contract as the network
/// holds it, and the proofs of the claim's keys before and after the block that pays the
/// holding.
struct StaleContractClaimFixture {
    request: BroadcastStateTransitionRequest,
    before: (Proof, ResponseMetadata),
    after: TransitionBlockState,
    stale_contract: Arc<DataContract>,
    contract: Arc<DataContract>,
    holder_id: Identifier,
    holder_balance_before: u64,
    last_claim: Option<ContractFeePotLastClaim>,
}

/// What the holder's 600,000 shares earned when the claim's block pays them: the pot took in
/// 12,345,000 credits for a million shares, 12 a share.
const HOLDER_PAID: u64 = 7_200_000;
const FEES_TAKEN_IN: u64 = 12_345_000;

/// `whole_pot_paid_before`: the owner was paid the whole pot out once, before the contract
/// declared its fee shares, so the pot has a last claim.
fn stale_contract_claim_fixture(whole_pot_paid_before: bool) -> StaleContractClaimFixture {
    let platform_version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let holder = Identity::random_identity(3, Some(21), platform_version).unwrap();
    drive
        .add_new_identity(
            holder.clone(),
            false,
            &BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .unwrap();
    let stale_contract = DataContract::from_json(
        json!({
            "$formatVersion": "1",
            "id": Identifier::from([0x76; 32]).to_string(Encoding::Base58),
            "ownerId": holder.id().to_string(Encoding::Base58),
            "version": 1,
            "config": { "$formatVersion": "1" },
            "documentSchemas": {
                "note": {
                    "type": "object",
                    "properties": {
                        "text": { "type": "string", "position": 0, "maxLength": 50 }
                    },
                    "additionalProperties": false
                }
            }
        }),
        true,
        platform_version,
    )
    .expect("expected the contract to register");
    let store = |contract: &DataContract| {
        drive
            .apply_contract(
                contract,
                BlockInfo::default(),
                true,
                None,
                None,
                platform_version,
            )
            .expect("expected to store the contract")
    };
    let apply = |operation: ContractFeePotOperationType| {
        drive
            .apply_drive_operations(
                vec![DriveOperation::ContractFeePotOperation(operation)],
                true,
                &BlockInfo::default(),
                None,
                platform_version,
            )
            .expect("expected to apply the operation")
    };
    store(&stale_contract);
    let contract_id = stale_contract.id();

    // What the client saw when it fetched the contract: no fee shares, and a pot the owner
    // may have been paid out of once.
    let last_claim = whole_pot_paid_before.then_some(ContractFeePotLastClaim {
        epoch_index: 0,
        time_ms: 1_000,
        claimant_id: holder.id(),
    });
    if let Some(last_claim) = last_claim {
        apply(ContractFeePotOperationType::SetLastClaim {
            contract_id,
            pot: ContractFeePot::Owner,
            last_claim,
        });
    }

    // Then the update that declares the fee shares lands, and fees arrive
    let mut contract = stale_contract.clone();
    contract.set_version(2);
    contract.set_config(
        contract
            .config()
            .clone()
            .with_fee_shares(Some(ContractFeeShares::V0(ContractFeeSharesV0 {
                total: 1_000_000,
                locked_until: None,
                allocations: vec![
                    ContractFeeShareAllocation {
                        identity: holder.id(),
                        shares: 600_000,
                        release: None,
                    },
                    ContractFeeShareAllocation {
                        identity: Identifier::from([0x77; 32]),
                        shares: 400_000,
                        release: None,
                    },
                ],
            }))),
    );
    store(&contract);
    apply(ContractFeePotOperationType::AddToPot {
        contract_id,
        pot: ContractFeePot::Owner,
        amount: FEES_TAKEN_IN,
    });

    let transition: StateTransition =
        ContractFeeClaimTransition::V0(ContractFeeClaimTransitionV0 {
            owner_id: holder.id(),
            data_contract_id: contract_id,
            identity_contract_nonce: 1,
            pot: ContractFeePot::Owner,
            ..Default::default()
        })
        .into();

    // The state the block before the claim's left
    let before = signed_proof_at(
        &drive,
        &transition,
        BLOCK_HEIGHT - 1,
        platform_version,
        &TEST_QUORUM,
    );

    // The claim of the holding, as its conversion writes it
    drive
        .apply_drive_operations(
            vec![
                DriveOperation::ContractFeePotOperation(
                    ContractFeePotOperationType::DeductFromPot {
                        contract_id,
                        pot: ContractFeePot::Owner,
                        amount: HOLDER_PAID,
                    },
                ),
                DriveOperation::IdentityOperation(IdentityOperationType::AddToIdentityBalance {
                    identity_id: holder.id().to_buffer(),
                    added_balance: HOLDER_PAID,
                }),
                DriveOperation::ContractFeePotOperation(
                    ContractFeePotOperationType::AddToFeeSharesPaidOut {
                        contract_id,
                        amount: HOLDER_PAID,
                    },
                ),
                DriveOperation::ContractFeePotOperation(
                    ContractFeePotOperationType::SetFeeShareHolding {
                        contract_id,
                        identity_id: holder.id(),
                        holding: ContractFeeShareHolding {
                            shares: 600_000,
                            settled_index: 12,
                            unclaimed: 0,
                        },
                    },
                ),
            ],
            true,
            &BlockInfo::default(),
            None,
            platform_version,
        )
        .expect("expected to apply the claim");
    let after = transition_block_state(&drive, &transition, &TEST_QUORUM);

    StaleContractClaimFixture {
        request: BroadcastStateTransitionRequest {
            witness: Vec::new(),
            state_transition: transition.serialize_to_bytes().unwrap(),
        },
        before,
        after,
        stale_contract: Arc::new(stale_contract),
        contract: Arc::new(contract),
        holder_id: holder.id(),
        holder_balance_before: holder.balance(),
        last_claim,
    }
}

/// The update that adds the fee shares lands between a client's fetch of the contract and the
/// block that executes its claim. The claim pays the client's holding. Read with the contract
/// the client holds, from before the declaration, the proof is the payout of the whole pot
/// with the last claim the pot had before the shares, or cannot be read at all when the pot
/// had none: neither is what happened. The proof itself says its state holds fee shares, so
/// the client knows its contract is out of date, and the same answer read with the contract
/// fetched again is the claim of the holding, with what the block paid.
#[test]
fn should_read_the_claim_of_a_holding_once_the_contract_from_before_the_fee_shares_is_replaced() {
    for whole_pot_paid_before in [true, false] {
        let fixture = stale_contract_claim_fixture(whole_pot_paid_before);
        let contract_id = fixture.contract.id();
        let answer = || response(fixture.after.clone(), Some(fixture.before.clone()));

        // With the contract from before the declaration
        let stale = verify_with(
            &ContractProvider(fixture.stale_contract.clone()),
            fixture.request.clone(),
            answer(),
        );
        match (fixture.last_claim, stale) {
            (Some(last_claim), Ok(verified)) => assert_eq!(
                verified.outcome.result(),
                &StateTransitionProofResult::VerifiedContractFeeClaim(
                    contract_id,
                    ContractFeePot::Owner,
                    last_claim,
                    FEES_TAKEN_IN - HOLDER_PAID,
                    BTreeMap::from([(
                        fixture.holder_id,
                        fixture.holder_balance_before + HOLDER_PAID
                    )]),
                ),
                "an earlier payout of the whole pot is read as this claim"
            ),
            (None, Err(error)) => assert!(
                error
                    .to_string()
                    .contains("the verifier's contract is from before the fee shares"),
                "{error}"
            ),
            (last_claim, stale) => panic!("{last_claim:?}: {stale:?}"),
        }

        // The proof says its state holds fee shares, whatever contract the client holds
        let shown = owner_pot_claim_proof_shows_fee_shares(
            &fixture.request,
            &answer(),
            &ContractProvider(fixture.stale_contract.clone()),
            PlatformVersion::latest(),
        )
        .expect("expected the proof to be asked");
        assert_eq!(shown, Some(true));

        // The same answer, with the contract fetched again
        let verified = verify_with(
            &ContractProvider(fixture.contract.clone()),
            fixture.request.clone(),
            answer(),
        )
        .expect("expected the answer to verify with the contract that declares the fee shares");
        let holding_after = ContractFeeShareHolding {
            shares: 600_000,
            settled_index: 12,
            unclaimed: 0,
        };
        assert_eq!(
            verified.outcome.result(),
            &StateTransitionProofResult::VerifiedContractFeeShareClaim(
                ContractFeeShareClaimState {
                    contract_id,
                    claimant_id: fixture.holder_id,
                    balance: fixture.holder_balance_before + HOLDER_PAID,
                    holding: Some(holding_after),
                    pot_credits: FEES_TAKEN_IN - HOLDER_PAID,
                    paid_out: u128::from(HOLDER_PAID),
                    owed: 0,
                    last_claim: fixture.last_claim,
                }
            )
        );
        assert!(verified.receipt.is_some());

        // The state before the block is read beside it. It is the same for every transition
        // of the block, so it cannot say what one of them paid: the reading carries the
        // receipt, which says the claim executed in this block, and the state the block left.
        assert!(matches!(
            verified.state_before_block,
            StateBeforeBlockVerification::Verified(_)
        ));
        assert_eq!(
            verified.receipt.as_ref().map(|receipt| receipt.code),
            Some(0)
        );
    }
}

/// A state without fee shares says so, and a claim that is not of an owner pot is not asked.
#[test]
fn should_tell_that_the_state_of_an_owner_pot_claim_holds_no_fee_shares() {
    let fixture = owner_pot_claim_fixture();
    let provider = ContractProvider(fixture.contract_before_update.clone());
    // The state before the block of that fixture holds no fee shares yet: its proof, signed
    // for its own block, is asked as the answer of a wait.
    let (proof, metadata) = fixture.before.clone();
    let before_as_an_answer = WaitForStateTransitionResultResponse {
        version: Some(Version::V0(WaitForStateTransitionResultResponseV0 {
            result: Some(WaitResult::Proof(proof)),
            metadata: Some(metadata),
            state_before_block: None,
            transaction_receipt: None,
        })),
    };
    assert_eq!(
        owner_pot_claim_proof_shows_fee_shares(
            &fixture.request,
            &before_as_an_answer,
            &provider,
            PlatformVersion::latest(),
        )
        .expect("expected the proof to be asked"),
        Some(false)
    );
    // The state the block left holds them: the update added them after the claim.
    assert_eq!(
        owner_pot_claim_proof_shows_fee_shares(
            &fixture.request,
            &response(fixture.after.clone(), None),
            &provider,
            PlatformVersion::latest(),
        )
        .expect("expected the proof to be asked"),
        Some(true)
    );

    // A transition that is no claim of an owner pot is not asked at all.
    let transfer = fixture_with(true, PlatformVersion::latest().protocol_version);
    assert_eq!(
        owner_pot_claim_proof_shows_fee_shares(
            &transfer.request,
            &response(transfer.after, None),
            &Provider,
            PlatformVersion::latest(),
        )
        .expect("expected the transition to be read"),
        None
    );
}
