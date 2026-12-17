//! Generation 1 of the processing held to generation 0's results: the same transitions, from
//! the same state, checked and processed at protocol version 16 and at the mock that selects
//! the generations separating authorization from execution.
//!
//! Two platforms are built alike and kept alike: every block runs on both, one at each version,
//! and must give the same check tx answer at both levels, the same result, fee and
//! classification for every transition, the same aggregated fees, and the same state root
//! after it. Processing a block's transitions writes no epoch record, so the state root covers
//! every write the transitions make and nothing that holds the protocol version number.

pub(in crate::execution::validation::state_transition) mod archive_settlement;

use super::execute_state_transition;
use crate::config::{PlatformConfig, PlatformTestConfig};
use crate::execution::check_tx::CheckTxLevel;
use crate::execution::validation::state_transition::authorization::ExecutionInput;
use crate::execution::validation::state_transition::state_transitions::test_helpers::{
    create_dummy_serialized_action, create_p2pqkh_address, test_orchard_recipient,
    TestAddressSigner, TestOrchardProver,
};
use crate::execution::validation::state_transition::state_transitions::tests::{
    create_dpns_identity_name_contest, serialized_dpns_name_vote, setup_add_key_to_identity,
    setup_identity_with_system_credits, setup_identity_without_adding_it,
    setup_masternode_voting_identity,
};
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use assert_matches::assert_matches;
use dpp::address_funds::{AddressFundsFeeStrategy, AddressFundsFeeStrategyStep};
use dpp::block::block_info::BlockInfo;
use dpp::consensus::basic::BasicError;
use dpp::consensus::signature::SignatureError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::dash_to_credits;
use dpp::dashcore::{Network, PrivateKey};
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::config::DataContractConfig;
use dpp::data_contract::document_type::random_document::{
    CreateRandomDocument, DocumentFieldFillSize, DocumentFieldFillType,
};
use dpp::data_contract::DataContract;
use dpp::document::DocumentV0Setters;
use dpp::fee::Credits;
use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
use dpp::identity::contract_bounds::ContractBounds;
use dpp::identity::core_script::CoreScript;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
use dpp::native_bls::NativeBlsModule;
use dpp::platform_value::{BinaryData, Bytes32, Identifier};
use dpp::prelude::IdentityNonce;
use dpp::serialization::{PlatformDeserializableUntrusted, PlatformSerializable, Signable};
use dpp::shielded::builder::build_shield_from_identity_transition;
use dpp::state_transition::address_funding_from_asset_lock_transition::methods::AddressFundingFromAssetLockTransitionMethodsV0;
use dpp::state_transition::address_funding_from_asset_lock_transition::v0::AddressFundingFromAssetLockTransitionV0;
use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::data_contract_create_transition::methods::DataContractCreateTransitionMethodsV0;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::state_transition::identity_create_transition::methods::IdentityCreateTransitionMethodsV0;
use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
use dpp::state_transition::identity_topup_transition::methods::IdentityTopUpTransitionMethodsV0;
use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
use dpp::state_transition::identity_update_transition::methods::IdentityUpdateTransitionMethodsV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::state_transition::shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0;
use dpp::state_transition::StateTransition;
use dpp::system_data_contracts::SystemDataContract;
use dpp::tests::fixtures::instant_asset_lock_proof_fixture;
use dpp::tests::json_document::json_document_to_contract_with_ids;
use dpp::version::PlatformVersion;
use dpp::voting::vote_choices::resource_vote_choice::ResourceVoteChoice;
use dpp::withdrawal::Pooling;
use drive::util::test_helpers::setup_contract;
use platform_version::version::mocks::v7_test::{TEST_PLATFORM_V7, TEST_PROTOCOL_VERSION_7};
use platform_version::version::mocks::{v10_test::TEST_PLATFORM_V10, v9_test::TEST_PLATFORM_V9};
use rand::prelude::StdRng;
use rand::SeedableRng;
use simple_signer::signer::SimpleSigner;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Two platforms built and kept alike: `latest` processes at protocol version 16, `split` at
/// the mock that separates authorization from execution.
pub(super) struct Twins {
    latest: TempPlatform<MockCoreRPCLike>,
    split: TempPlatform<MockCoreRPCLike>,
}

/// A block's outcome on one platform: the whole processing result, every transition's result,
/// and the state root after it.
struct BlockOutcome {
    processing_result: String,
    execution_results: Vec<StateTransitionExecutionResult>,
    state_root: [u8; 32],
}

pub(in crate::execution::validation::state_transition) fn platform() -> TempPlatform<MockCoreRPCLike>
{
    TestPlatformBuilder::new()
        .with_config(PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        })
        .with_latest_protocol_version()
        .build_with_mock_rpc()
        .set_genesis_state()
}

pub(in crate::execution::validation::state_transition) fn state_at(
    platform: &TempPlatform<MockCoreRPCLike>,
    protocol_version: u32,
) -> PlatformState {
    let mut state = platform.state.load().as_ref().clone();
    state.set_current_protocol_version_in_consensus(protocol_version);
    state
}

fn state_root(platform: &TempPlatform<MockCoreRPCLike>) -> [u8; 32] {
    platform
        .drive
        .grove
        .root_hash(None, &PlatformVersion::latest().drive.grove_version)
        .unwrap()
        .expect("expected the state root")
}

fn check_tx(
    platform: &TempPlatform<MockCoreRPCLike>,
    state: &PlatformState,
    raw_transition: &[u8],
    level: CheckTxLevel,
    platform_version: &PlatformVersion,
) -> String {
    let result = platform.check_tx(
        raw_transition,
        level,
        &PlatformRef {
            drive: &platform.drive,
            state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        },
        platform_version,
    );
    format!("{result:?}")
}

fn process_block(
    platform: &TempPlatform<MockCoreRPCLike>,
    state: &PlatformState,
    raw_transitions: &[Vec<u8>],
    platform_version: &PlatformVersion,
) -> BlockOutcome {
    let transaction = platform.drive.grove.start_transaction();
    let processing_result = platform
        .platform
        .process_raw_state_transitions(
            raw_transitions,
            state,
            &BlockInfo::default(),
            &transaction,
            platform_version,
            false,
            None,
        )
        .expect("expected to process the block");
    platform
        .drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .expect("expected to commit the block");
    BlockOutcome {
        processing_result: format!("{processing_result:?}"),
        execution_results: processing_result.into_execution_results(),
        state_root: state_root(platform),
    }
}

impl Twins {
    pub(super) fn new() -> Self {
        let twins = Twins {
            latest: platform(),
            split: platform(),
        };
        twins.assert_alike();
        twins
    }

    /// Repeat the differential on the same pre-block state with byte fees enabled.
    /// Neither transaction commits, so later fixtures still see the fee-off chain.
    fn compare_archive_settlement(&self, raw: &[Vec<u8>]) {
        let run = |p: &TempPlatform<MockCoreRPCLike>, pv: &PlatformVersion| {
            let state = state_at(p, pv.protocol_version);
            let mut checks = Vec::new();
            for tx in raw {
                for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
                    checks.push(check_tx(p, &state, tx, level, pv));
                }
            }
            let tx = p.drive.grove.start_transaction();
            let result = p
                .platform
                .process_raw_state_transitions(
                    raw,
                    &state,
                    &BlockInfo::default(),
                    &tx,
                    pv,
                    false,
                    None,
                )
                .unwrap();
            let root = p
                .drive
                .grove
                .root_hash(Some(&tx), &pv.drive.grove_version)
                .value
                .unwrap();
            (checks, format!("{result:?}"), root)
        };
        assert_eq!(
            run(&self.latest, &TEST_PLATFORM_V9),
            run(&self.split, &TEST_PLATFORM_V10)
        );
    }

    fn assert_alike(&self) {
        assert_eq!(
            state_root(&self.latest),
            state_root(&self.split),
            "the twins' states differ"
        );
    }

    /// Runs the same setup on both platforms; it is seeded, so both end alike. Returns what it
    /// returned on `latest`.
    pub(super) fn setup<T>(
        &mut self,
        setup: impl Fn(&mut TempPlatform<MockCoreRPCLike>) -> T,
    ) -> T {
        let result = setup(&mut self.latest);
        setup(&mut self.split);
        self.assert_alike();
        result
    }

    /// Checks each transition with check tx at both levels and processes them as one block, on
    /// both platforms, asserting both give the same answers and end in the same state. Returns
    /// the result of every transition.
    pub(super) fn process(
        &self,
        transitions: &[StateTransition],
    ) -> Vec<StateTransitionExecutionResult> {
        let raw_transitions = transitions
            .iter()
            .map(|transition| {
                transition
                    .serialize_to_bytes()
                    .expect("expected to serialize")
            })
            .collect::<Vec<_>>();
        self.compare_archive_settlement(&raw_transitions);
        let latest_version = PlatformVersion::latest();
        let latest_state = state_at(&self.latest, latest_version.protocol_version);
        let split_state = state_at(&self.split, TEST_PROTOCOL_VERSION_7);
        assert_eq!(
            split_state
                .current_platform_version()
                .expect("expected the mock")
                .drive_abci
                .validation_and_processing
                .process_state_transition,
            1
        );

        for (index, raw_transition) in raw_transitions.iter().enumerate() {
            for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
                assert_eq!(
                    check_tx(
                        &self.split,
                        &split_state,
                        raw_transition,
                        level,
                        &TEST_PLATFORM_V7
                    ),
                    check_tx(
                        &self.latest,
                        &latest_state,
                        raw_transition,
                        level,
                        latest_version
                    ),
                    "check tx {level:?} of transition {index} differs"
                );
            }
        }

        let latest = process_block(
            &self.latest,
            &latest_state,
            &raw_transitions,
            latest_version,
        );
        let split = process_block(
            &self.split,
            &split_state,
            &raw_transitions,
            &TEST_PLATFORM_V7,
        );
        assert_eq!(split.execution_results, latest.execution_results);
        assert_eq!(split.processing_result, latest.processing_result);
        assert_eq!(
            split.state_root, latest.state_root,
            "the state roots differ"
        );
        latest.execution_results
    }
}

/// An identity with its master and critical keys (0 and 1), plus a transfer key (2), and the
/// signer of all three.
pub(in crate::execution::validation::state_transition) struct Sender {
    pub(in crate::execution::validation::state_transition) identity: Identity,
    pub(in crate::execution::validation::state_transition) signer: SimpleSigner,
    pub(in crate::execution::validation::state_transition) critical_key: IdentityPublicKey,
    pub(in crate::execution::validation::state_transition) transfer_key: IdentityPublicKey,
}

pub(in crate::execution::validation::state_transition) fn sender(
    platform: &mut TempPlatform<MockCoreRPCLike>,
    seed: u64,
    credits: Credits,
) -> Sender {
    let (mut identity, mut signer, critical_key) =
        setup_identity_with_system_credits(platform, seed, credits);
    let transfer_key = setup_add_key_to_identity(
        platform,
        &mut identity,
        &mut signer,
        seed + 1,
        2,
        Purpose::TRANSFER,
        SecurityLevel::CRITICAL,
        KeyType::ECDSA_SECP256K1,
        None,
    );
    Sender {
        identity,
        signer,
        critical_key,
        transfer_key,
    }
}

/// Signs `transition` with `key`, which names the key in the transition
pub(in crate::execution::validation::state_transition) async fn signed_with(
    mut transition: StateTransition,
    signer: &SimpleSigner,
    key: &IdentityPublicKey,
) -> StateTransition {
    let signable_bytes = transition
        .signable_bytes()
        .expect("expected signable bytes");
    transition.set_signature(
        signer
            .sign(key, &signable_bytes)
            .await
            .expect("expected to sign"),
    );
    transition
}

/// The transition with one byte of its signature changed
fn with_tampered_signature(mut transition: StateTransition) -> StateTransition {
    let mut signature = transition
        .signature()
        .expect("expected a signature")
        .to_vec();
    signature[10] ^= 0x01;
    transition.set_signature(BinaryData::new(signature));
    transition
}

#[allow(clippy::too_many_arguments)]
pub(in crate::execution::validation::state_transition) async fn transfer(
    identity_id: Identifier,
    recipient_id: Identifier,
    amount: Credits,
    nonce: IdentityNonce,
    key_id: KeyID,
    signer: &SimpleSigner,
    signing_key: &IdentityPublicKey,
) -> StateTransition {
    let transition: StateTransition =
        IdentityCreditTransferTransition::from(IdentityCreditTransferTransitionV0 {
            identity_id,
            recipient_id,
            amount,
            nonce,
            user_fee_increase: 0,
            signature_public_key_id: key_id,
            signature: Default::default(),
        })
        .into();
    signed_with(transition, signer, signing_key).await
}

pub(super) fn assert_unpaid_signature_error(
    result: &StateTransitionExecutionResult,
    expected: impl Fn(&SignatureError) -> bool,
) {
    match result {
        StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::SignatureError(
            error,
        )) if expected(error) => {}
        result => panic!("expected an unpaid signature error, got {result:?}"),
    }
}

/// The identity-signed path: valid transfers, and transfers refused for each reason the check
/// refuses (a signature that does not verify, a replayed nonce, a balance short of the amount,
/// a disabled key, a key of a type that may not sign, a missing key, a missing identity, a
/// missing recipient), all without a fee, alike under both generations.
#[tokio::test]
async fn should_process_identity_signed_transitions_alike_under_both_generations() {
    let platform_version = PlatformVersion::latest();
    let mut twins = Twins::new();
    let sender_of = |platform: &mut TempPlatform<MockCoreRPCLike>| {
        let mut sender = sender(platform, 300, dash_to_credits!(5.0));
        // A key of a type that may not sign
        setup_add_key_to_identity(
            platform,
            &mut sender.identity,
            &mut sender.signer,
            303,
            3,
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            KeyType::EDDSA_25519_HASH160,
            None,
        );
        // A transfer key that is disabled
        let disabled_key = setup_add_key_to_identity(
            platform,
            &mut sender.identity,
            &mut sender.signer,
            304,
            4,
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
            None,
        );
        platform
            .drive
            .disable_identity_keys(
                sender.identity.id().to_buffer(),
                vec![disabled_key.id()],
                1,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to disable the key");
        (sender, disabled_key)
    };
    let recipient = twins.setup(|platform| sender(platform, 310, dash_to_credits!(0.1)));
    let (sender, disabled_key) = twins.setup(sender_of);
    let id = sender.identity.id();
    let recipient_id = recipient.identity.id();
    let signer = &sender.signer;
    let transfer_key = &sender.transfer_key;

    let results = twins.process(&[
        transfer(id, recipient_id, 1_000_000, 1, 2, signer, transfer_key).await,
        with_tampered_signature(
            transfer(id, recipient_id, 1_000_000, 2, 2, signer, transfer_key).await,
        ),
        transfer(id, recipient_id, 1_000_000, 1, 2, signer, transfer_key).await,
        transfer(
            id,
            recipient_id,
            dash_to_credits!(50.0),
            2,
            2,
            signer,
            transfer_key,
        )
        .await,
        transfer(id, recipient_id, 1_000_000, 2, 4, signer, &disabled_key).await,
        transfer(id, recipient_id, 1_000_000, 2, 3, signer, transfer_key).await,
        transfer(id, recipient_id, 1_000_000, 2, 99, signer, transfer_key).await,
        transfer(
            [5; 32].into(),
            recipient_id,
            1_000_000,
            1,
            2,
            signer,
            transfer_key,
        )
        .await,
        transfer(id, [6; 32].into(), 1_000_000, 2, 2, signer, transfer_key).await,
        transfer(id, recipient_id, 1_000_000, 3, 2, signer, transfer_key).await,
    ]);

    assert_matches!(
        results[0],
        StateTransitionExecutionResult::SuccessfulExecution { .. }
    );
    assert_unpaid_signature_error(&results[1], |error| {
        matches!(
            error,
            SignatureError::InvalidStateTransitionSignatureError(_)
        )
    });
    assert_matches!(
        results[2],
        StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::StateError(
            StateError::InvalidIdentityNonceError(_)
        ))
    );
    assert_matches!(
        results[3],
        StateTransitionExecutionResult::UnpaidConsensusError(_)
    );
    assert_unpaid_signature_error(&results[4], |error| {
        matches!(error, SignatureError::PublicKeyIsDisabledError(_))
    });
    assert_unpaid_signature_error(&results[5], |error| {
        matches!(error, SignatureError::InvalidIdentityPublicKeyTypeError(_))
    });
    assert_unpaid_signature_error(&results[6], |error| {
        matches!(error, SignatureError::MissingPublicKeyError(_))
    });
    assert_unpaid_signature_error(&results[7], |error| {
        matches!(error, SignatureError::IdentityNotFoundError(_))
    });
    assert_unpaid_signature_error(&results[8], |error| {
        matches!(
            error,
            SignatureError::IdentityNotFoundError(error)
                if error.identity_id() == Identifier::from([6; 32])
        )
    });
    assert_matches!(
        results[9],
        StateTransitionExecutionResult::SuccessfulExecution { .. }
    );
}

/// The note contract, owned by `owner_id`, written to the state
pub(in crate::execution::validation::state_transition) fn note_contract(
    platform: &mut TempPlatform<MockCoreRPCLike>,
    owner_id: Identifier,
) -> DataContract {
    setup_contract(
        &platform.drive,
        "tests/supporting_files/contract/note/note-contract-keep-history.json",
        None,
        Some(owner_id.to_buffer()),
        None::<fn(&mut DataContract)>,
        None,
        None,
    )
}

/// A create of a contract owned by `owner`, at identity nonce 1, signed with `key`
pub(in crate::execution::validation::state_transition) async fn contract_create(
    owner: &Identity,
    key: &IdentityPublicKey,
    signer: &SimpleSigner,
) -> StateTransition {
    let platform_version = PlatformVersion::latest();
    let mut contract = json_document_to_contract_with_ids(
        "tests/supporting_files/contract/dpns/dpns-contract-contested-unique-index.json",
        None,
        Some(owner.id()),
        false,
        platform_version,
    )
    .expect("expected the contract");
    contract.set_config(
        DataContractConfig::default_for_version(platform_version).expect("expected a config"),
    );
    DataContractCreateTransition::new_from_data_contract(
        contract,
        1,
        &owner.clone().into_partial_identity_info(),
        key.id(),
        signer,
        platform_version,
        None,
    )
    .await
    .expect("expected a contract create")
}

/// A create of a random note of `owner_id`, signed with `key`
pub(in crate::execution::validation::state_transition) async fn note_create(
    note_contract: &DataContract,
    owner_id: Identifier,
    key: &IdentityPublicKey,
    signer: &SimpleSigner,
    identity_contract_nonce: IdentityNonce,
    seed: u64,
) -> StateTransition {
    let platform_version = PlatformVersion::latest();
    let note_type = note_contract
        .document_type_for_name("note")
        .expect("expected the note type");
    let mut rng = StdRng::seed_from_u64(seed);
    let entropy = Bytes32::random_with_rng(&mut rng);
    let mut note = note_type
        .random_document_with_identifier_and_entropy(
            &mut rng,
            owner_id,
            entropy,
            DocumentFieldFillType::FillIfNotRequired,
            DocumentFieldFillSize::AnyDocumentFillSize,
            platform_version,
        )
        .expect("expected a note");
    note.set_id_for_creation(
        note_type,
        &entropy.0,
        identity_contract_nonce,
        platform_version,
    )
    .expect("expected the note id");
    BatchTransition::new_document_creation_transition_from_document(
        note,
        note_type,
        entropy.0,
        key,
        identity_contract_nonce,
        0,
        None,
        signer,
        platform_version,
        None,
    )
    .await
    .expect("expected a note create")
}

/// The other identity-signed kinds, each through its own path of the processing: a data
/// contract create, valid and with a signature that does not verify; a document create through
/// the advanced structure validated with state; identity updates, one adding a key of a type
/// that may no longer be added, one adding a key, one disabling a key the identity does not
/// have, a paid failure; and withdrawals, one signed with a key of the wrong purpose.
#[tokio::test]
async fn should_process_contracts_documents_updates_and_withdrawals_alike_under_both_generations() {
    let platform_version = PlatformVersion::latest();
    let mut twins = Twins::new();
    let sender = twins.setup(|platform| sender(platform, 400, dash_to_credits!(5.0)));
    let owner_id = sender.identity.id();
    let note_contract = twins.setup(|platform| note_contract(platform, owner_id));
    let signer = &sender.signer;

    let contract_create = contract_create(&sender.identity, &sender.critical_key, signer).await;
    let note_create = note_create(
        &note_contract,
        owner_id,
        &sender.critical_key,
        signer,
        1,
        401,
    )
    .await;
    let mut rng = StdRng::seed_from_u64(402);

    let update_adding = |key_type: KeyType, rng: &mut StdRng| {
        let (added_key, added_private_key) = IdentityPublicKey::random_key_with_known_attributes(
            5,
            rng,
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            key_type,
            None,
            platform_version,
        )
        .expect("expected a key");
        let mut update_signer = signer.clone();
        update_signer.add_identity_public_key(added_key.clone(), added_private_key);
        (added_key, update_signer)
    };
    // An update names the revision it moves the identity to
    let mut identity_at_revision_1 = sender.identity.clone();
    identity_at_revision_1.set_revision(1);
    let mut identity_at_revision_2 = sender.identity.clone();
    identity_at_revision_2.set_revision(2);
    let (classical_key, classical_signer) = update_adding(KeyType::ECDSA_SECP256K1, &mut rng);
    let classical_update = IdentityUpdateTransition::try_from_identity_with_signer(
        &identity_at_revision_1,
        &0,
        vec![classical_key],
        vec![],
        2,
        0,
        &classical_signer,
        platform_version,
        None,
    )
    .await
    .expect("expected an identity update");
    let (hash_key, hash_signer) = update_adding(KeyType::ML_DSA_65_HASH256, &mut rng);
    let update = IdentityUpdateTransition::try_from_identity_with_signer(
        &identity_at_revision_1,
        &0,
        vec![hash_key],
        vec![],
        2,
        0,
        &hash_signer,
        platform_version,
        None,
    )
    .await
    .expect("expected an identity update");
    let missing_key_update = IdentityUpdateTransition::try_from_identity_with_signer(
        &identity_at_revision_2,
        &0,
        vec![],
        vec![77],
        3,
        0,
        signer,
        platform_version,
        None,
    )
    .await
    .expect("expected an identity update");

    let results = twins.process(&[
        contract_create.clone(),
        with_tampered_signature(contract_create),
        note_create,
        classical_update,
        update,
        missing_key_update,
        withdrawal(owner_id, 4, signer, &sender.transfer_key).await,
        withdrawal(owner_id, 5, signer, &sender.critical_key).await,
    ]);

    assert_matches!(
        results[0],
        StateTransitionExecutionResult::SuccessfulExecution { .. }
    );
    assert_matches!(
        results[1],
        StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::SignatureError(_))
    );
    assert_matches!(
        results[2],
        StateTransitionExecutionResult::SuccessfulExecution { .. }
    );
    // A classical key may not be added, refused without a fee
    assert_matches!(
        results[3],
        StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::BasicError(
            BasicError::ClassicalIdentityPublicKeyNotAllowedError(_)
        ))
    );
    assert_matches!(
        results[4],
        StateTransitionExecutionResult::SuccessfulExecution { .. }
    );
    // Disabling a key the identity does not have is a paid failure
    assert_matches!(
        results[5],
        StateTransitionExecutionResult::PaidConsensusError { .. }
    );
    assert_matches!(
        results[6],
        StateTransitionExecutionResult::SuccessfulExecution { .. }
    );
    assert_unpaid_signature_error(&results[7], |error| {
        matches!(
            error,
            SignatureError::InvalidSignaturePublicKeyPurposeError(_)
        )
    });
}

/// A withdrawal of 0.1 Dash to a Core address, signed with `key`
async fn withdrawal(
    identity_id: Identifier,
    nonce: IdentityNonce,
    signer: &SimpleSigner,
    key: &IdentityPublicKey,
) -> StateTransition {
    let mut rng = StdRng::seed_from_u64(402);
    let transition: StateTransition = IdentityCreditWithdrawalTransitionV1 {
        identity_id,
        amount: dash_to_credits!(0.1),
        core_fee_per_byte: 1,
        pooling: Pooling::Never,
        output_script: Some(CoreScript::random_p2pkh(&mut rng)),
        nonce,
        user_fee_increase: 0,
        signature_public_key_id: key.id(),
        signature: Default::default(),
    }
    .into();
    signed_with(transition, signer, key).await
}

/// A fresh one-time key and an instant asset lock proof that pays to it
pub(in crate::execution::validation::state_transition) fn asset_lock(
    seed: u64,
) -> (dpp::prelude::AssetLockProof, Vec<u8>) {
    let mut rng = StdRng::seed_from_u64(seed);
    let (_, private_key) = KeyType::ECDSA_SECP256K1
        .random_public_and_private_key_data(&mut rng, PlatformVersion::latest())
        .expect("expected a key");
    let proof = instant_asset_lock_proof_fixture(
        Some(PrivateKey::from_byte_array(&private_key, Network::Testnet).expect("a key")),
        None,
    );
    (proof, private_key.to_vec())
}

/// The transition signed with another one-time key than the asset lock's
pub(in crate::execution::validation::state_transition) fn signed_with_another_one_time_key(
    mut transition: StateTransition,
    seed: u64,
) -> StateTransition {
    let (_, other_private_key) = asset_lock(seed);
    let signable_bytes = transition
        .signable_bytes()
        .expect("expected signable bytes");
    let signature =
        dpp::dashcore::signer::sign(&signable_bytes, &other_private_key).expect("expected to sign");
    transition.set_signature(BinaryData::new(signature.to_vec()));
    transition
}

pub(in crate::execution::validation::state_transition) async fn identity_create(
    seed: u64,
    key_type: KeyType,
) -> StateTransition {
    identity_create_with_lock(seed, key_type, asset_lock(seed)).await
}

async fn identity_create_with_lock(
    seed: u64,
    key_type: KeyType,
    (proof, private_key): (dpp::prelude::AssetLockProof, Vec<u8>),
) -> StateTransition {
    let platform_version = PlatformVersion::latest();
    let mut rng = StdRng::seed_from_u64(seed + 1);
    let mut signer = SimpleSigner::default();
    let mut public_keys = BTreeMap::new();
    for (id, security_level) in [(0, SecurityLevel::MASTER), (1, SecurityLevel::CRITICAL)] {
        let (key, private_key) = IdentityPublicKey::random_key_with_known_attributes(
            id,
            &mut rng,
            Purpose::AUTHENTICATION,
            security_level,
            key_type,
            None,
            platform_version,
        )
        .expect("expected a key");
        signer.add_identity_public_key(key.clone(), private_key);
        public_keys.insert(id, key);
    }
    let identity: Identity = dpp::identity::IdentityV0 {
        id: proof.create_identifier().expect("expected an identifier"),
        public_keys,
        balance: 0,
        revision: 0,
    }
    .into();
    IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
        &identity,
        proof,
        &private_key,
        &signer,
        &NativeBlsModule,
        0,
        platform_version,
    )
    .await
    .expect("expected an identity create")
}

pub(in crate::execution::validation::state_transition) fn top_up(
    identity: &Identity,
    seed: u64,
) -> StateTransition {
    let (proof, private_key) = asset_lock(seed);
    IdentityTopUpTransition::try_from_identity_with_private_key(
        identity,
        proof,
        &private_key,
        0,
        PlatformVersion::latest(),
        None,
    )
    .expect("expected a top up")
}

pub(in crate::execution::validation::state_transition) async fn address_funding(
    seed: u64,
) -> StateTransition {
    let (proof, private_key) = asset_lock(seed);
    let mut outputs = BTreeMap::new();
    outputs.insert(create_p2pqkh_address(seed as u8), None);
    AddressFundingFromAssetLockTransitionV0::try_from_asset_lock_with_signer_and_private_key(
        proof,
        &private_key,
        BTreeMap::new(),
        outputs,
        AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::ReduceOutput(0)]),
        &TestAddressSigner::new(),
        0,
        PlatformVersion::latest(),
    )
    .await
    .expect("expected an address funding")
}

/// The asset lock path: identity creates, top ups and address fundings, each valid and signed
/// with another key than the asset lock's, which is refused without a fee; an authorized
/// identity create that fails and pays from its asset lock; and an identity create whose asset
/// lock is already spent; alike under both generations.
#[tokio::test]
async fn should_process_asset_lock_transitions_alike_under_both_generations() {
    let mut twins = Twins::new();
    let identity = twins
        .setup(|platform| sender(platform, 500, dash_to_credits!(1.0)))
        .identity;

    let created = identity_create(510, KeyType::ML_DSA_65_HASH256).await;
    let results = twins.process(&[
        created.clone(),
        signed_with_another_one_time_key(
            identity_create(520, KeyType::ML_DSA_65_HASH256).await,
            521,
        ),
        top_up(&identity, 530),
        signed_with_another_one_time_key(top_up(&identity, 540), 541),
        address_funding(550).await,
        signed_with_another_one_time_key(address_funding(560).await, 561),
        // Authorized, but with classical keys that may no longer be added: paid from the
        // asset lock
        identity_create(570, KeyType::ECDSA_SECP256K1).await,
    ]);
    for valid in [0, 2, 4] {
        assert_matches!(
            results[valid],
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }
    for refused in [1, 3, 5] {
        assert_unpaid_signature_error(&results[refused], |error| {
            matches!(error, SignatureError::BasicECDSAError(_))
        });
    }
    assert_matches!(
        results[6],
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::BasicError(
                BasicError::ClassicalIdentityPublicKeyNotAllowedError(_)
            ),
            ..
        }
    );

    // The asset lock of the first identity create is spent
    let results = twins.process(&[created]);
    assert_matches!(
        results[0],
        StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::BasicError(
            BasicError::IdentityAssetLockTransactionOutPointAlreadyConsumedError(_)
        ))
    );
}

/// The checks generation 2 runs after the signature: a key bound to a contract signing
/// outside a batch, a limited key signing a data contract, a key whose budget is spent, a
/// limited key that may sign, and a bound key signing a batch outside its contract, alike
/// under both generations.
#[tokio::test]
async fn should_process_limited_and_bound_keys_alike_under_both_generations() {
    let platform_version = PlatformVersion::latest();
    let mut twins = Twins::new();
    let setup = |platform: &mut TempPlatform<MockCoreRPCLike>| {
        let credits = dash_to_credits!(5.0);
        let (mut identity, mut signer, _) = setup_identity_without_adding_it(600, credits);
        let mut rng = StdRng::seed_from_u64(601);
        let mut add_key = |id: KeyID,
                           security_level: SecurityLevel,
                           contract_bounds: Option<ContractBounds>,
                           total_budget: Option<Credits>| {
            let (key, private_key) = IdentityPublicKey::random_key_with_known_attributes(
                id,
                &mut rng,
                Purpose::AUTHENTICATION,
                security_level,
                KeyType::ECDSA_SECP256K1,
                contract_bounds,
                platform_version,
            )
            .expect("expected a key");
            let key = key.with_limits(total_budget, None);
            signer.add_identity_public_key(key.clone(), private_key);
            identity.add_public_key(key.clone());
            key
        };
        let bound_key = add_key(
            2,
            SecurityLevel::HIGH,
            Some(ContractBounds::SingleContract {
                id: SystemDataContract::DPNS.id(),
            }),
            None,
        );
        let budgeted_key = add_key(3, SecurityLevel::HIGH, None, Some(dash_to_credits!(1.0)));
        let spent_key = add_key(4, SecurityLevel::HIGH, None, Some(0));
        platform
            .drive
            .add_to_system_credits(credits, None, platform_version)
            .expect("expected to add to system credits");
        platform
            .drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to add the identity");
        let note_contract = note_contract(platform, identity.id());
        (
            identity,
            signer,
            bound_key,
            budgeted_key,
            spent_key,
            note_contract,
        )
    };
    let (identity, signer, bound_key, budgeted_key, spent_key, note_contract) = twins.setup(setup);
    let id = identity.id();

    let results = twins.process(&[
        contract_create(&identity, &bound_key, &signer).await,
        contract_create(&identity, &budgeted_key, &signer).await,
        note_create(&note_contract, id, &spent_key, &signer, 1, 602).await,
        note_create(&note_contract, id, &budgeted_key, &signer, 1, 603).await,
        // The builder refuses a key out of its bounds, so this one is signed again with it
        signed_with(
            {
                let mut transition =
                    note_create(&note_contract, id, &budgeted_key, &signer, 2, 604).await;
                transition.set_signature_public_key_id(bound_key.id());
                transition
            },
            &signer,
            &bound_key,
        )
        .await,
    ]);

    assert_unpaid_signature_error(&results[0], |error| {
        matches!(error, SignatureError::ContractBoundedKeyNonBatchError(_))
    });
    assert_unpaid_signature_error(&results[1], |error| {
        matches!(
            error,
            SignatureError::PublicKeyWithLimitsCannotSignDataContractTransitionError(_)
        )
    });
    assert_unpaid_signature_error(&results[2], |error| {
        matches!(error, SignatureError::PublicKeyBudgetExhaustedError(_))
    });
    assert_matches!(
        results[3],
        StateTransitionExecutionResult::SuccessfulExecution { .. }
    );
    // The bound key passes the identity-signed check on a batch, which holds it to its bounds
    assert!(!matches!(
        results[4],
        StateTransitionExecutionResult::SuccessfulExecution { .. }
    ));
}

/// Execution binds the witness to the transition it executes: a witness of another transition
/// is refused without a fee, also one made with the same key, and the transition's own
/// witness authorizes it.
#[tokio::test]
async fn should_refuse_a_witness_of_another_transition() {
    let mut platform = platform();
    let recipient_id = sender(&mut platform, 710, dash_to_credits!(0.1))
        .identity
        .id();
    let sender = sender(&mut platform, 700, dash_to_credits!(1.0));
    let id = sender.identity.id();
    let key = &sender.transfer_key;
    let state = state_at(&platform, TEST_PROTOCOL_VERSION_7);
    let platform_ref = PlatformRef {
        drive: &platform.drive,
        state: &state,
        config: &platform.config,
        core_rpc: &platform.core_rpc,
    };
    let execute = |transition: &StateTransition, authorization: &StateTransition| {
        execute_state_transition(
            &platform_ref,
            &BlockInfo::default(),
            &ExecutionInput::from_legacy_form(transition, 0, &TEST_PLATFORM_V7)
                .expect("expected the execution input"),
            authorization,
            None,
            &TEST_PLATFORM_V7,
        )
        .expect("expected the transition to be processed")
    };

    let transfer_of = |amount| transfer(id, recipient_id, amount, 1, key.id(), &sender.signer, key);
    let first_transfer = transfer_of(1_000_000).await;
    let second_transfer = transfer_of(2_000_000).await;
    let refused = execute(&first_transfer, &second_transfer);
    assert_matches!(
        refused.errors.as_slice(),
        [ConsensusError::SignatureError(
            SignatureError::InvalidStateTransitionSignatureError(_)
        )]
    );
    assert!(refused.data.is_none());
    assert!(execute(&first_transfer, &first_transfer).is_valid_with_data());

    let first_top_up = top_up(&sender.identity, 720);
    let second_top_up = top_up(&sender.identity, 730);
    let refused = execute(&first_top_up, &second_top_up);
    assert_matches!(
        refused.errors.as_slice(),
        [ConsensusError::SignatureError(
            SignatureError::BasicECDSAError(_)
        )]
    );
    assert!(refused.data.is_none());
    assert!(execute(&first_top_up, &first_top_up).is_valid_with_data());
}

/// A masternode's voting identity and the DPNS contest it votes in.
struct Voter {
    dpns_contract: Arc<DataContract>,
    contender_id: Identifier,
    pro_tx_hash: Identifier,
    signer: SimpleSigner,
    voting_key: IdentityPublicKey,
}

/// Opens a DPNS name contest and lists a masternode that may vote in it. Seeded, so it ends
/// alike on both twins.
async fn voter(platform: &mut TempPlatform<MockCoreRPCLike>) -> Voter {
    let platform_version = PlatformVersion::latest();
    let platform_state = platform.state.load().as_ref().clone();
    let (contender, _, dpns_contract) = create_dpns_identity_name_contest(
        platform,
        &platform_state,
        800,
        "quantum",
        platform_version,
    )
    .await;
    let (pro_tx_hash, _, signer, voting_key) =
        setup_masternode_voting_identity(platform, 810, platform_version);
    Voter {
        dpns_contract,
        contender_id: contender.id(),
        pro_tx_hash,
        signer,
        voting_key,
    }
}

/// A masternode vote, which fetches neither the voter's balance nor its revision and is paid
/// from the contest's prefunded balance: a valid vote, the same vote with a signature that does
/// not verify, and the vote replayed, alike under both generations.
#[tokio::test]
async fn should_process_masternode_votes_alike_under_both_generations() {
    let platform_version = PlatformVersion::latest();
    let mut twins = Twins::new();
    let voter_on_latest = voter(&mut twins.latest).await;
    let voter_on_split = voter(&mut twins.split).await;
    twins.assert_alike();
    assert_eq!(voter_on_latest.pro_tx_hash, voter_on_split.pro_tx_hash);
    let Voter {
        dpns_contract,
        contender_id,
        pro_tx_hash,
        signer,
        voting_key,
    } = voter_on_latest;
    let vote = StateTransition::deserialize_from_bytes_untrusted(
        &serialized_dpns_name_vote(
            &dpns_contract,
            ResourceVoteChoice::TowardsIdentity(contender_id),
            "quantum",
            &signer,
            pro_tx_hash,
            &voting_key,
            1,
            platform_version,
        )
        .await,
    )
    .expect("expected a masternode vote");

    let results = twins.process(&[with_tampered_signature(vote.clone()), vote.clone(), vote]);

    assert_unpaid_signature_error(&results[0], |error| {
        matches!(
            error,
            SignatureError::InvalidStateTransitionSignatureError(_)
        )
    });
    assert_matches!(
        results[1],
        StateTransitionExecutionResult::SuccessfulExecution { .. }
    );
    assert_matches!(
        results[2],
        StateTransitionExecutionResult::UnpaidConsensusError(_)
    );
}

/// A shield from an identity, whose identity signature authorization verifies and whose bundle
/// execution verifies in the transform: a valid shield, the same shield with a signature that
/// does not verify, a signed shield whose bundle does not prove (a paid failure), and the valid
/// shield replayed, alike under both generations.
#[tokio::test]
async fn should_process_shields_from_identities_alike_under_both_generations() {
    let platform_version = PlatformVersion::latest();
    let mut twins = Twins::new();
    let sender = twins.setup(|platform| sender(platform, 900, dash_to_credits!(5.0)));
    let id = sender.identity.id();
    let signer = &sender.signer;
    let transfer_key = &sender.transfer_key;
    let shield = build_shield_from_identity_transition(
        &sender.identity,
        &test_orchard_recipient(),
        5_000,
        1,
        signer,
        Some(transfer_key),
        0,
        &TestOrchardProver,
        [0u8; 36],
        None,
        platform_version,
    )
    .await
    .expect("expected a shield from identity");
    let unprovable = signed_with(
        ShieldFromIdentityTransitionV0 {
            identity_id: id,
            amount: 1_000,
            actions: vec![create_dummy_serialized_action()],
            anchor: [42; 32],
            proof: vec![7; 100],
            binding_signature: [0; 64],
            nonce: 2,
            user_fee_increase: 0,
            signature_public_key_id: transfer_key.id(),
            signature: Default::default(),
        }
        .into(),
        signer,
        transfer_key,
    )
    .await;

    let results = twins.process(&[
        with_tampered_signature(shield.clone()),
        shield.clone(),
        unprovable,
        shield,
    ]);

    assert_unpaid_signature_error(&results[0], |error| {
        matches!(
            error,
            SignatureError::InvalidStateTransitionSignatureError(_)
        )
    });
    assert_matches!(
        results[1],
        StateTransitionExecutionResult::SuccessfulExecution { .. }
    );
    assert_matches!(
        results[2],
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::InvalidShieldedProofError(_)),
            ..
        }
    );
    assert_matches!(
        results[3],
        StateTransitionExecutionResult::UnpaidConsensusError(_)
    );
}
