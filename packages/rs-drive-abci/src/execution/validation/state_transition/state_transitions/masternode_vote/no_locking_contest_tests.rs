//! Contests on a unique index resolved without locking
//! (`ContestedIndexResolution::MasternodeVoteNoLocking`, protocol version 14): no Lock choice,
//! a single contender is awarded when the join window closes, a second contender opens the
//! vote window, and a tie goes to the earliest contender. From protocol version 14 a vote
//! towards an identity must name a contender of the poll, on these contests and on DPNS ones.

use crate::execution::validation::state_transition::state_transitions::tests::{
    create_dpns_identity_name_contest, dpns_name_vote_poll, first_time_check_tx_errors,
    get_vote_states, perform_vote, perform_votes_multi, serialized_dpns_name_vote,
    setup_identity, setup_masternode_voting_identity,
};
use super::end_date_cleanup_tests::end_of_block_test_versions;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use crate::test::helpers::state_mutation_guard::{
    assert_check_tx_valid_at_all_levels, check_tx_at_all_levels,
};
use assert_matches::assert_matches;
use dapi_grpc::platform::v0::get_contested_resource_vote_state_request::get_contested_resource_vote_state_request_v0::ResultType;
use dapi_grpc::platform::v0::get_contested_resource_vote_state_response::get_contested_resource_vote_state_response_v0::{
    finished_vote_info, FinishedVoteInfo,
};
use dpp::block::block_info::BlockInfo;
use dpp::block::extended_block_info::v0::ExtendedBlockInfoV0;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::state::voting::vote_choice_not_allowed_for_vote_poll_error::VoteChoiceNotAllowedForVotePollError;
use dpp::consensus::ConsensusError;
use dpp::dash_to_credits;
use dpp::dashcore::Network;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
use dpp::data_contract::document_type::random_document::{
    CreateRandomDocument, DocumentFieldFillSize, DocumentFieldFillType,
};
use dpp::data_contract::DataContract;
use dpp::document::{DocumentV0Getters, DocumentV0Setters};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::{Identity, IdentityPublicKey, TimestampMillis};
use dpp::platform_value::{Bytes32, Value};
use dpp::prelude::Identifier;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::tests::json_document::json_document_to_json_value;
use dpp::util::hash::hash_double;
use dpp::util::strings::convert_to_homograph_safe_chars;
use dpp::voting::vote_choices::resource_vote_choice::ResourceVoteChoice;
use dpp::voting::vote_polls::contested_document_resource_vote_poll::ContestedDocumentResourceVotePoll;
use dpp::voting::vote_polls::VotePoll;
use drive::drive::votes::paths::{
    vote_end_date_queries_tree_path_vec,
    RESOURCE_ABSTAIN_VOTE_TREE_KEY_U8_32, RESOURCE_LOCK_VOTE_TREE_KEY_U8_32,
    RESOURCE_STORED_INFO_KEY_U8_32,
};
use drive::drive::votes::resolved::vote_polls::contested_document_resource_vote_poll::resolve::ContestedDocumentResourceVotePollResolver;
use drive::query::VotePollsByEndDateDriveQuery;
use drive::grovedb::TreeType;
use drive::util::common::encode::encode_u64;
use drive::util::test_helpers::{setup_contract, vote_poll_end_dates};
use platform_version::version::PlatformVersion;
use rand::prelude::StdRng;
use rand::{Rng, SeedableRng};
use serde_json::json;
use simple_signer::signer::SimpleSigner;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// The DPNS-shaped fixture whose `parentNameAndLabel` index is resolved without locking.
const NO_LOCKING_CONTRACT: &str =
    "tests/supporting_files/contract/dpns/dpns-contract-contested-unique-index-no-locking.json";
const NAME: &str = "quantum";
/// A second name, for a contest running alongside the one for `NAME`.
const OTHER_NAME: &str = "quasar";

type IdentityInfo = (Identity, SimpleSigner, IdentityPublicKey);

fn block(time_ms: TimestampMillis, height: u64) -> BlockInfo {
    BlockInfo {
        time_ms,
        height,
        core_height: 42,
        epoch: Default::default(),
    }
}

fn setup() -> (
    TempPlatform<MockCoreRPCLike>,
    &'static PlatformVersion,
    DataContract,
    StdRng,
) {
    setup_at(PlatformVersion::latest())
}

/// [`setup`] on a chain born at `platform_version`.
fn setup_at(
    platform_version: &'static PlatformVersion,
) -> (
    TempPlatform<MockCoreRPCLike>,
    &'static PlatformVersion,
    DataContract,
    StdRng,
) {
    let mut platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(platform_version.protocol_version)
        .build_with_mock_rpc()
        .set_genesis_state();
    let mut rng = StdRng::seed_from_u64(0x9010_C41A);
    let owner = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let contract = setup_contract(
        &platform.drive,
        NO_LOCKING_CONTRACT,
        None,
        Some(owner.0.id().to_buffer()),
        None::<fn(&mut DataContract)>,
        None,
        Some(platform_version),
    );
    (platform, platform_version, contract, rng)
}

/// The join window and the poll duration the platform under test applies.
fn windows(
    platform: &TempPlatform<MockCoreRPCLike>,
    platform_version: &PlatformVersion,
) -> (TimestampMillis, TimestampMillis) {
    match platform.config.network {
        Network::Mainnet => (
            platform_version
                .dpp
                .validation
                .voting
                .allow_other_contenders_time_mainnet_ms,
            platform_version
                .dpp
                .voting_versions
                .default_vote_poll_time_duration_mainnet_ms,
        ),
        _ => (
            platform_version
                .dpp
                .validation
                .voting
                .allow_other_contenders_time_testing_ms,
            platform_version
                .dpp
                .voting_versions
                .default_vote_poll_time_duration_test_network_ms,
        ),
    }
}

fn vote_poll(contract: &DataContract) -> VotePoll {
    vote_poll_for(contract, NAME)
}

fn vote_poll_for(contract: &DataContract, name: &str) -> VotePoll {
    VotePoll::ContestedDocumentResourceVotePoll(dpns_name_vote_poll(contract, name))
}

/// The serialized preorder and domain creations of one contender for `name`.
async fn contest_transitions(
    contract: &DataContract,
    name: &str,
    (identity, signer, key): &IdentityInfo,
    salt_discriminator: u8,
    rng: &mut StdRng,
    platform_version: &PlatformVersion,
) -> (Vec<u8>, Vec<u8>) {
    let preorder = contract
        .document_type_for_name("preorder")
        .expect("expected preorder document type");
    let domain = contract
        .document_type_for_name("domain")
        .expect("expected domain document type");
    let entropy = Bytes32::random_with_rng(rng);
    let mut preorder_document = preorder
        .random_document_with_identifier_and_entropy(
            rng,
            identity.id(),
            entropy,
            DocumentFieldFillType::FillIfNotRequired,
            DocumentFieldFillSize::AnyDocumentFillSize,
            platform_version,
        )
        .expect("expected a random preorder document");
    preorder_document
        .set_id_for_creation(preorder, &entropy.0, 2, platform_version)
        .expect("expected to set the document id");
    let mut domain_document = domain
        .random_document_with_identifier_and_entropy(
            rng,
            identity.id(),
            entropy,
            DocumentFieldFillType::FillIfNotRequired,
            DocumentFieldFillSize::AnyDocumentFillSize,
            platform_version,
        )
        .expect("expected a random domain document");
    domain_document
        .set_id_for_creation(domain, &entropy.0, 3, platform_version)
        .expect("expected to set the document id");
    domain_document.set("parentDomainName", "dash".into());
    domain_document.set("normalizedParentDomainName", "dash".into());
    domain_document.set("label", name.into());
    domain_document.set(
        "normalizedLabel",
        convert_to_homograph_safe_chars(name).into(),
    );
    domain_document.set("records.identity", domain_document.owner_id().into());
    domain_document.set("subdomainRules.allowSubdomains", false.into());
    let mut salt: [u8; 32] = [0u8; 32];
    salt[31] = salt_discriminator;
    let mut salted_domain_buffer: Vec<u8> = vec![];
    salted_domain_buffer.extend(salt);
    salted_domain_buffer.extend((convert_to_homograph_safe_chars(name) + ".dash").as_bytes());
    preorder_document.set("saltedDomainHash", hash_double(salted_domain_buffer).into());
    domain_document.set("preorderSalt", salt.into());
    let preorder_transition = BatchTransition::new_document_creation_transition_from_document(
        preorder_document,
        preorder,
        entropy.0,
        key,
        2,
        0,
        None,
        signer,
        platform_version,
        None,
    )
    .await
    .expect("expect to create preorder batch transition");
    let domain_transition = BatchTransition::new_document_creation_transition_from_document(
        domain_document,
        domain,
        entropy.0,
        key,
        3,
        0,
        None,
        signer,
        platform_version,
        None,
    )
    .await
    .expect("expect to create domain batch transition");
    (
        preorder_transition
            .serialize_to_bytes()
            .expect("serialize preorder transition"),
        domain_transition
            .serialize_to_bytes()
            .expect("serialize domain transition"),
    )
}

/// Processes transitions in a block at `time_ms` and expects every one of them to pass.
fn process_valid(
    platform: &TempPlatform<MockCoreRPCLike>,
    transitions: &[Vec<u8>],
    time_ms: TimestampMillis,
    platform_version: &PlatformVersion,
) {
    let platform_state = platform.state.load();
    let transaction = platform.drive.grove.start_transaction();
    let processing_result = platform
        .platform
        .process_raw_state_transitions(
            transitions,
            &platform_state,
            &block(time_ms, 1),
            &transaction,
            platform_version,
            false,
            None,
        )
        .expect("expected to process state transitions");
    platform
        .drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .expect("expected to commit transaction");
    assert_eq!(
        processing_result.valid_count(),
        transitions.len(),
        "every transition should pass: {:?}",
        processing_result.execution_results()
    );
}

/// A contender joins the contest for `NAME`: the preorder at `time_ms`, the domain one second
/// later. Returns the domain's block time, which is when the contest starts or is joined.
async fn join(
    platform: &TempPlatform<MockCoreRPCLike>,
    contract: &DataContract,
    identity: &IdentityInfo,
    salt_discriminator: u8,
    time_ms: TimestampMillis,
    rng: &mut StdRng,
    platform_version: &PlatformVersion,
) -> TimestampMillis {
    join_contest_for(
        platform,
        contract,
        NAME,
        identity,
        salt_discriminator,
        time_ms,
        rng,
        platform_version,
    )
    .await
}

/// A contender joins the contest for `name`, as [`join`] does for `NAME`.
#[allow(clippy::too_many_arguments)]
async fn join_contest_for(
    platform: &TempPlatform<MockCoreRPCLike>,
    contract: &DataContract,
    name: &str,
    identity: &IdentityInfo,
    salt_discriminator: u8,
    time_ms: TimestampMillis,
    rng: &mut StdRng,
    platform_version: &PlatformVersion,
) -> TimestampMillis {
    let (preorder, domain) = contest_transitions(
        contract,
        name,
        identity,
        salt_discriminator,
        rng,
        platform_version,
    )
    .await;
    process_valid(platform, &[preorder], time_ms, platform_version);
    process_valid(platform, &[domain], time_ms + 1000, platform_version);
    time_ms + 1000
}

fn end_dates(
    platform: &TempPlatform<MockCoreRPCLike>,
    platform_version: &PlatformVersion,
) -> Vec<(TimestampMillis, VotePoll)> {
    VotePollsByEndDateDriveQuery {
        start_time: None,
        end_time: None,
        limit: None,
        offset: None,
        order_ascending: true,
    }
    .execute_no_proof(&platform.drive, None, &mut vec![], platform_version)
    .expect("expected the end date entries")
    .into_iter()
    .flat_map(|(time, polls)| polls.into_iter().map(move |poll| (time, poll)))
    .collect()
}

/// Ends every poll due at `time_ms`, as the block at that time would.
fn end_polls_at(
    platform: &TempPlatform<MockCoreRPCLike>,
    time_ms: TimestampMillis,
    height: u64,
    platform_version: &PlatformVersion,
) {
    let mut platform_state = (**platform.state.load()).clone();
    let block_info = block(time_ms, height);
    platform_state.set_last_committed_block_info(Some(
        ExtendedBlockInfoV0 {
            basic_info: block_info,
            app_hash: platform
                .drive
                .grove
                .root_hash(None, &platform_version.drive.grove_version)
                .unwrap()
                .unwrap(),
            quorum_hash: [0u8; 32],
            block_id_hash: [0u8; 32],
            proposer_pro_tx_hash: [0u8; 32],
            signature: [0u8; 96],
            round: 0,
        }
        .into(),
    ));
    platform.state.store(Arc::new(platform_state));
    let platform_state = platform.state.load();
    let transaction = platform.drive.grove.start_transaction();
    platform
        .check_for_ended_vote_polls(
            &platform_state,
            &platform_state,
            &block_info,
            Some(&transaction),
            platform_version,
        )
        .expect("expected to check for ended vote polls");
    platform
        .drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .expect("expected to commit transaction");
}

/// The identity the finished contest was awarded to, if it finished.
fn winner(
    platform: &TempPlatform<MockCoreRPCLike>,
    contract: &DataContract,
    platform_version: &PlatformVersion,
) -> Option<Identifier> {
    winner_for(platform, contract, NAME, platform_version)
}

/// The identity the finished contest for `name` was awarded to, if it finished.
fn winner_for(
    platform: &TempPlatform<MockCoreRPCLike>,
    contract: &DataContract,
    name: &str,
    platform_version: &PlatformVersion,
) -> Option<Identifier> {
    let platform_state = platform.state.load();
    let (_, _, _, finished_vote_info) = get_vote_states(
        platform,
        &platform_state,
        contract,
        name,
        None,
        true,
        None,
        ResultType::DocumentsAndVoteTally,
        platform_version,
    );
    finished_vote_info.map(
        |FinishedVoteInfo {
             finished_vote_outcome,
             won_by_identity_id,
             ..
         }| {
            assert_eq!(
                finished_vote_outcome,
                finished_vote_info::FinishedVoteOutcome::TowardsIdentity as i32,
                "a contest without locking always has a winner"
            );
            Identifier::from_vec(won_by_identity_id.expect("expected a winner"))
                .expect("expected an identifier")
        },
    )
}

/// A block refuses a Lock vote without charging anyone, and its proposer drops it, so check_tx
/// refuses it when it is broadcast: the voter gets the error instead of a vote that never lands.
#[tokio::test]
async fn should_refuse_a_lock_vote_when_it_is_broadcast() {
    let (mut platform, platform_version, contract, mut rng) = setup();
    let alice = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let bob = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    join(
        &platform,
        &contract,
        &alice,
        1,
        10_000,
        &mut rng,
        platform_version,
    )
    .await;
    join(
        &platform,
        &contract,
        &bob,
        2,
        20_000,
        &mut rng,
        platform_version,
    )
    .await;

    let (pro_tx_hash, _, signer, voting_key) =
        setup_masternode_voting_identity(&mut platform, 0x10c, platform_version);
    let lock_vote = serialized_dpns_name_vote(
        &contract,
        ResourceVoteChoice::Lock,
        NAME,
        &signer,
        pro_tx_hash,
        &voting_key,
        1,
        platform_version,
    )
    .await;

    assert_eq!(
        first_time_check_tx_errors(
            &platform,
            &platform.state.load(),
            &lock_vote,
            platform_version
        ),
        vec![VoteChoiceNotAllowedForVotePollError::new(
            vote_poll(&contract),
            ResourceVoteChoice::Lock
        )
        .into()]
    );
}

/// A vote waiting in the mempool when its contest ends is one no block takes any more, so the
/// next recheck evicts it.
#[tokio::test]
async fn should_evict_a_waiting_vote_once_its_contest_has_ended() {
    let (mut platform, platform_version, contract, mut rng) = setup();
    let (join_window, _) = windows(&platform, platform_version);
    let alice = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let start = join(
        &platform,
        &contract,
        &alice,
        1,
        10_000,
        &mut rng,
        platform_version,
    )
    .await;
    let (pro_tx_hash, _, signer, voting_key) =
        setup_masternode_voting_identity(&mut platform, 0x10c, platform_version);
    let vote = serialized_dpns_name_vote(
        &contract,
        ResourceVoteChoice::TowardsIdentity(alice.0.id()),
        NAME,
        &signer,
        pro_tx_hash,
        &voting_key,
        1,
        platform_version,
    )
    .await;
    assert_check_tx_valid_at_all_levels(&platform, &vote, "a vote on an open contest");

    end_polls_at(&platform, start + join_window, 11, platform_version);
    assert_eq!(
        winner(&platform, &contract, platform_version),
        Some(alice.0.id())
    );

    for (level, result) in check_tx_at_all_levels(&platform, &vote) {
        assert_matches!(
            result.expect("expected check tx to run").errors.as_slice(),
            [ConsensusError::StateError(
                StateError::VotePollNotAvailableForVotingError(_)
            )],
            "{level:?}"
        );
    }
}

#[tokio::test]
async fn should_refuse_a_lock_vote_and_accept_the_other_choices() {
    let (mut platform, platform_version, contract, mut rng) = setup();
    let alice = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let bob = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    join(
        &platform,
        &contract,
        &alice,
        1,
        10_000,
        &mut rng,
        platform_version,
    )
    .await;
    join(
        &platform,
        &contract,
        &bob,
        2,
        20_000,
        &mut rng,
        platform_version,
    )
    .await;

    let (pro_tx_hash, _, signer, voting_key) =
        setup_masternode_voting_identity(&mut platform, 0x10c, platform_version);
    let platform_state = platform.state.load();
    let refused =
        VoteChoiceNotAllowedForVotePollError::new(vote_poll(&contract), ResourceVoteChoice::Lock)
            .to_string();
    perform_vote(
        &mut platform,
        &platform_state,
        &contract,
        ResourceVoteChoice::Lock,
        NAME,
        &signer,
        pro_tx_hash,
        &voting_key,
        1,
        Some(&refused),
        platform_version,
    )
    .await;
    perform_vote(
        &mut platform,
        &platform_state,
        &contract,
        ResourceVoteChoice::Abstain,
        NAME,
        &signer,
        pro_tx_hash,
        &voting_key,
        1,
        None,
        platform_version,
    )
    .await;
    let (abstaining, locking, tallies) = tallies_of(&platform, &contract, platform_version);
    assert_eq!(abstaining, Some(1));
    assert_eq!(locking, Some(0));
    assert!(tallies.contains(&(alice.0.id(), Some(0))));
    assert!(tallies.contains(&(bob.0.id(), Some(0))));

    // The same masternode changes its vote: a changed vote replaces the previous one
    perform_vote(
        &mut platform,
        &platform_state,
        &contract,
        ResourceVoteChoice::TowardsIdentity(alice.0.id()),
        NAME,
        &signer,
        pro_tx_hash,
        &voting_key,
        2,
        None,
        platform_version,
    )
    .await;

    // The masternode changed its vote, so its abstain vote is gone and alice has it
    let (abstaining, locking, tallies) = tallies_of(&platform, &contract, platform_version);
    assert_eq!(abstaining, Some(0));
    assert_eq!(locking, Some(0));
    assert!(tallies.contains(&(alice.0.id(), Some(1))));
    assert!(tallies.contains(&(bob.0.id(), Some(0))));
}

/// The abstain and lock tallies and every contender's tally of the still-running contest.
fn tallies_of(
    platform: &TempPlatform<MockCoreRPCLike>,
    contract: &DataContract,
    platform_version: &PlatformVersion,
) -> (Option<u32>, Option<u32>, Vec<(Identifier, Option<u32>)>) {
    let platform_state = platform.state.load();
    let (contenders, abstaining, locking, finished) = get_vote_states(
        platform,
        &platform_state,
        contract,
        NAME,
        None,
        true,
        None,
        ResultType::DocumentsAndVoteTally,
        platform_version,
    );
    assert!(finished.is_none());
    let tallies = contenders
        .iter()
        .map(|contender| (contender.identity_id(), contender.vote_tally()))
        .collect();
    (abstaining, locking, tallies)
}

#[tokio::test]
async fn should_award_a_single_contender_when_the_join_window_closes() {
    let (mut platform, platform_version, contract, mut rng) = setup();
    let (join_window, poll_duration) = windows(&platform, platform_version);
    let alice = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let start = join(
        &platform,
        &contract,
        &alice,
        1,
        10_000,
        &mut rng,
        platform_version,
    )
    .await;

    assert_eq!(
        end_dates(&platform, platform_version),
        vec![(start + join_window, vote_poll(&contract))],
        "the contest ends with its join window while it has one contender"
    );
    assert!(start + join_window < start + poll_duration);

    end_polls_at(&platform, start + join_window - 1, 10, platform_version);
    assert_eq!(winner(&platform, &contract, platform_version), None);

    end_polls_at(&platform, start + join_window, 11, platform_version);
    assert_eq!(
        winner(&platform, &contract, platform_version),
        Some(alice.0.id())
    );
    assert!(vote_poll_end_dates(&platform.drive, platform_version).is_empty());
}

#[tokio::test]
async fn should_open_the_vote_window_when_a_second_contender_joins() {
    let (mut platform, platform_version, contract, mut rng) = setup();
    let (join_window, poll_duration) = windows(&platform, platform_version);
    let alice = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let bob = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let carol = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let start = join(
        &platform,
        &contract,
        &alice,
        1,
        10_000,
        &mut rng,
        platform_version,
    )
    .await;
    join(
        &platform,
        &contract,
        &bob,
        2,
        start + 60_000,
        &mut rng,
        platform_version,
    )
    .await;

    assert_eq!(
        end_dates(&platform, platform_version),
        vec![(start + poll_duration, vote_poll(&contract))],
        "the second contender moves the end to the full poll duration"
    );
    // Read raw, as the end dates above cannot show a time with no entry: the join window's end
    // date goes with its only entry, since an empty one would take a slot of the per-block read
    // of ended vote polls
    assert_eq!(
        vote_poll_end_dates(&platform.drive, platform_version),
        BTreeMap::from([(
            start + poll_duration,
            BTreeSet::from([vote_poll(&contract)
                .unique_id(platform_version)
                .expect("expected a vote poll id")]),
        )]),
        "no end date is left at the end of the join window"
    );

    // A third contender finds the end date there already
    join(
        &platform,
        &contract,
        &carol,
        3,
        start + 120_000,
        &mut rng,
        platform_version,
    )
    .await;
    assert_eq!(
        end_dates(&platform, platform_version),
        vec![(start + poll_duration, vote_poll(&contract))]
    );

    perform_votes_multi(
        &mut platform,
        &contract,
        vec![
            (ResourceVoteChoice::TowardsIdentity(bob.0.id()), 3),
            (ResourceVoteChoice::TowardsIdentity(alice.0.id()), 2),
            (ResourceVoteChoice::Abstain, 1),
        ],
        NAME,
        100,
        None,
        platform_version,
    )
    .await;

    end_polls_at(&platform, start + join_window, 10, platform_version);
    assert_eq!(
        winner(&platform, &contract, platform_version),
        None,
        "the join window closing no longer ends the contest"
    );

    end_polls_at(&platform, start + poll_duration, 11, platform_version);
    assert_eq!(
        winner(&platform, &contract, platform_version),
        Some(bob.0.id()),
        "plurality"
    );
    assert!(vote_poll_end_dates(&platform.drive, platform_version).is_empty());
}

/// Two contests started in the same block share the end date of their join window. A second
/// contender moving one of them keeps that end date for the other; it goes once the other moves.
/// Both then end in the one block at the end of their vote window.
#[tokio::test]
async fn should_keep_a_shared_join_window_end_date_until_its_last_contest_moves() {
    for platform_version in end_of_block_test_versions() {
        keep_a_shared_join_window_end_date_until_its_last_contest_moves(platform_version).await;
    }
}

async fn keep_a_shared_join_window_end_date_until_its_last_contest_moves(
    platform_version: &'static PlatformVersion,
) {
    let (mut platform, platform_version, contract, mut rng) = setup_at(platform_version);
    let (join_window, poll_duration) = windows(&platform, platform_version);
    let alice = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let bob = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let carol = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let dave = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let unique_id = |name| {
        vote_poll_for(&contract, name)
            .unique_id(platform_version)
            .expect("expected a vote poll id")
    };

    // Both preorders in one block, then both domains in the next, which starts both contests
    let (alice_preorder, alice_domain) =
        contest_transitions(&contract, NAME, &alice, 1, &mut rng, platform_version).await;
    let (carol_preorder, carol_domain) =
        contest_transitions(&contract, OTHER_NAME, &carol, 2, &mut rng, platform_version).await;
    process_valid(
        &platform,
        &[alice_preorder, carol_preorder],
        10_000,
        platform_version,
    );
    let start = 11_000;
    process_valid(
        &platform,
        &[alice_domain, carol_domain],
        start,
        platform_version,
    );
    assert_eq!(
        vote_poll_end_dates(&platform.drive, platform_version),
        BTreeMap::from([(
            start + join_window,
            BTreeSet::from([unique_id(NAME), unique_id(OTHER_NAME)]),
        )])
    );

    join_contest_for(
        &platform,
        &contract,
        NAME,
        &bob,
        3,
        start + 60_000,
        &mut rng,
        platform_version,
    )
    .await;
    assert_eq!(
        vote_poll_end_dates(&platform.drive, platform_version),
        BTreeMap::from([
            (start + join_window, BTreeSet::from([unique_id(OTHER_NAME)])),
            (start + poll_duration, BTreeSet::from([unique_id(NAME)])),
        ]),
        "the join window's end date stays for the contest still under it"
    );

    join_contest_for(
        &platform,
        &contract,
        OTHER_NAME,
        &dave,
        4,
        start + 120_000,
        &mut rng,
        platform_version,
    )
    .await;
    assert_eq!(
        vote_poll_end_dates(&platform.drive, platform_version),
        BTreeMap::from([(
            start + poll_duration,
            BTreeSet::from([unique_id(NAME), unique_id(OTHER_NAME)]),
        )]),
        "the join window's end date goes with its last contest"
    );

    // Nobody voted, so each contest goes to its earliest contender, both in this one block
    end_polls_at(&platform, start + poll_duration, 10, platform_version);
    assert_eq!(
        winner_for(&platform, &contract, NAME, platform_version),
        Some(alice.0.id())
    );
    assert_eq!(
        winner_for(&platform, &contract, OTHER_NAME, platform_version),
        Some(carol.0.id())
    );
    assert!(vote_poll_end_dates(&platform.drive, platform_version).is_empty());
}

/// End dates left with no contest under them take a slot each of the read of ended contests.
/// As many of them as a block reads, due before a contest, would leave nothing to end in every
/// block; the block removes them first and ends the contest behind them.
#[tokio::test]
async fn should_end_a_contest_behind_end_dates_left_empty() {
    for platform_version in end_of_block_test_versions() {
        end_a_contest_behind_end_dates_left_empty(platform_version).await;
    }
}

async fn end_a_contest_behind_end_dates_left_empty(platform_version: &'static PlatformVersion) {
    let (mut platform, platform_version, contract, mut rng) = setup_at(platform_version);
    let (join_window, _) = windows(&platform, platform_version);
    let alice = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let start = join(
        &platform,
        &contract,
        &alice,
        1,
        10_000,
        &mut rng,
        platform_version,
    )
    .await;
    let maximum_vote_polls_to_process = platform_version
        .drive_abci
        .validation_and_processing
        .event_constants
        .maximum_vote_polls_to_process as TimestampMillis;
    for empty_end_date in 1..=maximum_vote_polls_to_process {
        platform
            .drive
            .grove_insert_empty_tree(
                vote_end_date_queries_tree_path_vec().as_slice().into(),
                encode_u64(empty_end_date).as_slice(),
                TreeType::NormalTree,
                None,
                None,
                &mut vec![],
                &platform_version.drive,
            )
            .expect("expected to insert an empty end date");
    }
    let mut end_dates_before = (1..=maximum_vote_polls_to_process)
        .map(|empty_end_date| (empty_end_date, BTreeSet::new()))
        .collect::<BTreeMap<_, _>>();
    end_dates_before.insert(
        start + join_window,
        BTreeSet::from([vote_poll(&contract)
            .unique_id(platform_version)
            .expect("expected a vote poll id")]),
    );
    assert_eq!(
        vote_poll_end_dates(&platform.drive, platform_version),
        end_dates_before
    );

    end_polls_at(&platform, start + join_window, 10, platform_version);
    assert_eq!(
        winner(&platform, &contract, platform_version),
        Some(alice.0.id()),
        "the contest behind the empty end dates ends"
    );
    assert!(vote_poll_end_dates(&platform.drive, platform_version).is_empty());
}

#[tokio::test]
async fn should_award_a_tie_to_the_earliest_contender() {
    let (mut platform, platform_version, contract, mut rng) = setup();
    let (_, poll_duration) = windows(&platform, platform_version);
    let alice = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let bob = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let start = join(
        &platform,
        &contract,
        &alice,
        1,
        10_000,
        &mut rng,
        platform_version,
    )
    .await;
    join(
        &platform,
        &contract,
        &bob,
        2,
        start + 60_000,
        &mut rng,
        platform_version,
    )
    .await;

    perform_votes_multi(
        &mut platform,
        &contract,
        vec![
            (ResourceVoteChoice::TowardsIdentity(bob.0.id()), 2),
            (ResourceVoteChoice::TowardsIdentity(alice.0.id()), 2),
        ],
        NAME,
        100,
        None,
        platform_version,
    )
    .await;

    end_polls_at(&platform, start + poll_duration, 11, platform_version);
    assert_eq!(
        winner(&platform, &contract, platform_version),
        Some(alice.0.id()),
        "alice joined first"
    );
}

#[tokio::test]
async fn should_award_the_earliest_contender_when_nobody_votes() {
    let (mut platform, platform_version, contract, mut rng) = setup();
    let (_, poll_duration) = windows(&platform, platform_version);
    let alice = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let bob = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let start = join(
        &platform,
        &contract,
        &alice,
        1,
        10_000,
        &mut rng,
        platform_version,
    )
    .await;
    join(
        &platform,
        &contract,
        &bob,
        2,
        start + 60_000,
        &mut rng,
        platform_version,
    )
    .await;

    end_polls_at(&platform, start + poll_duration, 11, platform_version);
    assert_eq!(
        winner(&platform, &contract, platform_version),
        Some(alice.0.id())
    );
}

/// The DPNS rule keeps its Lock choice, and from protocol version 14 its ties go to the
/// earliest contender too: two documents created in the same block tie on time and
/// heights, so the smaller document id wins.
#[tokio::test]
async fn should_award_a_dpns_tie_to_the_earliest_contender_from_version_14() {
    let platform_version = PlatformVersion::latest();
    let mut platform = TestPlatformBuilder::new()
        .with_latest_protocol_version()
        .build_with_mock_rpc()
        .set_genesis_state();
    let platform_state = platform.state.load();
    let (contender_1, contender_2, dpns_contract) = create_dpns_identity_name_contest(
        &mut platform,
        &platform_state,
        7,
        NAME,
        platform_version,
    )
    .await;
    perform_votes_multi(
        &mut platform,
        dpns_contract.as_ref(),
        vec![
            (ResourceVoteChoice::TowardsIdentity(contender_1.id()), 4),
            (ResourceVoteChoice::TowardsIdentity(contender_2.id()), 4),
        ],
        NAME,
        10,
        None,
        platform_version,
    )
    .await;
    let (contenders, _, _, _) = get_vote_states(
        &platform,
        &platform_state,
        dpns_contract.as_ref(),
        NAME,
        None,
        true,
        None,
        ResultType::DocumentsAndVoteTally,
        platform_version,
    );
    let earliest = contenders
        .iter()
        .map(|contender| {
            let document = contender
                .document()
                .as_ref()
                .expect("expected the contender's document");
            (document.id(), contender.identity_id())
        })
        .min()
        .expect("expected contenders")
        .1;

    let (_, poll_duration) = windows(&platform, platform_version);
    end_polls_at(&platform, poll_duration + 300_000, 11, platform_version);
    assert_eq!(
        winner(&platform, dpns_contract.as_ref(), platform_version),
        Some(earliest)
    );
}

/// The ids a vote towards an identity may not name: the reserved keys under which a poll keeps
/// its lock votes, its abstain votes and its stored info, and an identity that is not a contender.
fn non_contender_ids(rng: &mut StdRng) -> [Identifier; 4] {
    [
        Identifier::new(RESOURCE_LOCK_VOTE_TREE_KEY_U8_32),
        Identifier::new(RESOURCE_ABSTAIN_VOTE_TREE_KEY_U8_32),
        Identifier::new(RESOURCE_STORED_INFO_KEY_U8_32),
        Identifier::new(rng.gen()),
    ]
}

type MasternodeInfo = (Identifier, Identity, SimpleSigner, IdentityPublicKey);

/// `masternode`'s vote towards `identity_id`, its first, is refused, unpaid.
async fn refuse_vote_towards(
    platform: &mut TempPlatform<MockCoreRPCLike>,
    contract: &DataContract,
    identity_id: Identifier,
    (pro_tx_hash, _, signer, voting_key): &MasternodeInfo,
    platform_version: &PlatformVersion,
) {
    let choice = ResourceVoteChoice::TowardsIdentity(identity_id);
    let refused =
        VoteChoiceNotAllowedForVotePollError::new(vote_poll(contract), choice).to_string();
    let platform_state = platform.state.load();
    perform_vote(
        platform,
        &platform_state,
        contract,
        choice,
        NAME,
        signer,
        *pro_tx_hash,
        voting_key,
        1,
        Some(&refused),
        platform_version,
    )
    .await;
}

/// `masternode`'s vote for `choice` with `nonce` passes.
async fn vote(
    platform: &mut TempPlatform<MockCoreRPCLike>,
    contract: &DataContract,
    choice: ResourceVoteChoice,
    (pro_tx_hash, _, signer, voting_key): &MasternodeInfo,
    nonce: u64,
    platform_version: &PlatformVersion,
) {
    let platform_state = platform.state.load();
    perform_vote(
        platform,
        &platform_state,
        contract,
        choice,
        NAME,
        signer,
        *pro_tx_hash,
        voting_key,
        nonce,
        None,
        platform_version,
    )
    .await;
}

#[tokio::test]
async fn should_refuse_a_vote_towards_an_identity_that_is_not_a_contender() {
    let (mut platform, platform_version, contract, mut rng) = setup();
    let alice = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let bob = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    join(
        &platform,
        &contract,
        &alice,
        1,
        10_000,
        &mut rng,
        platform_version,
    )
    .await;
    join(
        &platform,
        &contract,
        &bob,
        2,
        20_000,
        &mut rng,
        platform_version,
    )
    .await;

    let masternode = setup_masternode_voting_identity(&mut platform, 0x7a1, platform_version);
    for identity_id in non_contender_ids(&mut rng) {
        refuse_vote_towards(
            &mut platform,
            &contract,
            identity_id,
            &masternode,
            platform_version,
        )
        .await;
    }
    let (abstaining, locking, tallies) = tallies_of(&platform, &contract, platform_version);
    assert_eq!(abstaining, Some(0));
    assert_eq!(locking, Some(0));
    assert_eq!(tallies.len(), 2, "only alice and bob are contenders");
    assert!(tallies.contains(&(alice.0.id(), Some(0))));
    assert!(tallies.contains(&(bob.0.id(), Some(0))));

    // The refused votes took no nonce: the same masternode's first vote counts
    vote(
        &mut platform,
        &contract,
        ResourceVoteChoice::TowardsIdentity(alice.0.id()),
        &masternode,
        1,
        platform_version,
    )
    .await;
    let (_, _, tallies) = tallies_of(&platform, &contract, platform_version);
    assert!(tallies.contains(&(alice.0.id(), Some(1))));
}

/// The DPNS rule refuses the same ids, and keeps every choice it offers: a contender, abstain
/// and lock, with a masternode moving its vote between them.
#[tokio::test]
async fn should_refuse_a_dpns_vote_towards_an_identity_that_is_not_a_contender() {
    let platform_version = PlatformVersion::latest();
    let mut platform = TestPlatformBuilder::new()
        .with_latest_protocol_version()
        .build_with_mock_rpc()
        .set_genesis_state();
    let platform_state = platform.state.load();
    let (contender_1, contender_2, dpns_contract) = create_dpns_identity_name_contest(
        &mut platform,
        &platform_state,
        7,
        NAME,
        platform_version,
    )
    .await;
    let mut rng = StdRng::seed_from_u64(0x7a2);
    let masternode = setup_masternode_voting_identity(&mut platform, 0x7a2, platform_version);

    for identity_id in non_contender_ids(&mut rng) {
        refuse_vote_towards(
            &mut platform,
            dpns_contract.as_ref(),
            identity_id,
            &masternode,
            platform_version,
        )
        .await;
    }
    let (abstaining, locking, tallies) =
        tallies_of(&platform, dpns_contract.as_ref(), platform_version);
    assert_eq!(abstaining, Some(0));
    assert_eq!(locking, Some(0));
    assert_eq!(
        tallies,
        vec![(contender_1.id(), Some(0)), (contender_2.id(), Some(0))]
    );

    for (nonce, choice, expected) in [
        (1, ResourceVoteChoice::Lock, (0, 1, 0, 0)),
        (2, ResourceVoteChoice::Abstain, (1, 0, 0, 0)),
        (
            3,
            ResourceVoteChoice::TowardsIdentity(contender_1.id()),
            (0, 0, 1, 0),
        ),
        (
            4,
            ResourceVoteChoice::TowardsIdentity(contender_2.id()),
            (0, 0, 0, 1),
        ),
    ] {
        vote(
            &mut platform,
            dpns_contract.as_ref(),
            choice,
            &masternode,
            nonce,
            platform_version,
        )
        .await;
        let (abstaining, locking, tallies) =
            tallies_of(&platform, dpns_contract.as_ref(), platform_version);
        let (abstain, lock, towards_1, towards_2) = expected;
        assert_eq!(
            (abstaining, locking, tallies),
            (
                Some(abstain),
                Some(lock),
                vec![
                    (contender_1.id(), Some(towards_1)),
                    (contender_2.id(), Some(towards_2))
                ]
            ),
            "after the vote {choice:?}"
        );
    }
}

/// Before, a vote towards the lock tree's key was counted as Lock, so such votes locked a
/// contest that is meant to always have a winner.
#[tokio::test]
async fn should_award_a_contest_without_locking_whose_lock_key_votes_were_refused() {
    let (mut platform, platform_version, contract, mut rng) = setup();
    let (_, poll_duration) = windows(&platform, platform_version);
    let alice = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let bob = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let start = join(
        &platform,
        &contract,
        &alice,
        1,
        10_000,
        &mut rng,
        platform_version,
    )
    .await;
    join(
        &platform,
        &contract,
        &bob,
        2,
        start + 60_000,
        &mut rng,
        platform_version,
    )
    .await;

    for (seed, reserved_key) in [
        (100, RESOURCE_LOCK_VOTE_TREE_KEY_U8_32),
        (101, RESOURCE_LOCK_VOTE_TREE_KEY_U8_32),
        (102, RESOURCE_LOCK_VOTE_TREE_KEY_U8_32),
        (103, RESOURCE_ABSTAIN_VOTE_TREE_KEY_U8_32),
    ] {
        let masternode = setup_masternode_voting_identity(&mut platform, seed, platform_version);
        refuse_vote_towards(
            &mut platform,
            &contract,
            Identifier::new(reserved_key),
            &masternode,
            platform_version,
        )
        .await;
    }
    perform_votes_multi(
        &mut platform,
        &contract,
        vec![(ResourceVoteChoice::TowardsIdentity(alice.0.id()), 2)],
        NAME,
        104,
        None,
        platform_version,
    )
    .await;
    let (abstaining, locking, tallies) = tallies_of(&platform, &contract, platform_version);
    assert_eq!(abstaining, Some(0));
    assert_eq!(locking, Some(0));
    assert!(tallies.contains(&(alice.0.id(), Some(2))));
    assert!(tallies.contains(&(bob.0.id(), Some(0))));

    end_polls_at(&platform, start + poll_duration, 11, platform_version);
    assert_eq!(
        winner(&platform, &contract, platform_version),
        Some(alice.0.id())
    );
}

/// `check_for_ended_vote_polls` 1 ignores the lock tally of a contest without locking, which
/// vote validation keeps at zero: lock votes written straight to Drive do not lock it.
#[tokio::test]
async fn should_award_a_contest_without_locking_whatever_its_lock_tally_holds() {
    let (mut platform, platform_version, contract, mut rng) = setup();
    let (_, poll_duration) = windows(&platform, platform_version);
    let alice = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let bob = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let start = join(
        &platform,
        &contract,
        &alice,
        1,
        10_000,
        &mut rng,
        platform_version,
    )
    .await;
    join(
        &platform,
        &contract,
        &bob,
        2,
        start + 60_000,
        &mut rng,
        platform_version,
    )
    .await;
    perform_votes_multi(
        &mut platform,
        &contract,
        vec![(ResourceVoteChoice::TowardsIdentity(alice.0.id()), 1)],
        NAME,
        100,
        None,
        platform_version,
    )
    .await;

    let resolved_vote_poll = dpns_name_vote_poll(&contract, NAME)
        .resolve_owned(&platform.drive, None, platform_version)
        .expect("expected to resolve the vote poll");
    for voter in 1..=3u8 {
        platform
            .drive
            .register_contested_resource_identity_vote(
                [voter; 32],
                1,
                resolved_vote_poll.clone(),
                ResourceVoteChoice::Lock,
                None,
                &BlockInfo::default(),
                None,
                platform_version,
            )
            .expect("expected to write a lock vote");
    }
    let (_, locking, tallies) = tallies_of(&platform, &contract, platform_version);
    assert_eq!(locking, Some(3));
    assert!(tallies.contains(&(alice.0.id(), Some(1))));

    end_polls_at(&platform, start + poll_duration, 11, platform_version);
    assert_eq!(
        winner(&platform, &contract, platform_version),
        Some(alice.0.id())
    );
}

#[tokio::test]
async fn should_accept_a_vote_towards_an_identity_once_it_joins_the_contest() {
    let (mut platform, platform_version, contract, mut rng) = setup();
    let alice = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let bob = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let carol = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let start = join(
        &platform,
        &contract,
        &alice,
        1,
        10_000,
        &mut rng,
        platform_version,
    )
    .await;
    join(
        &platform,
        &contract,
        &bob,
        2,
        start + 60_000,
        &mut rng,
        platform_version,
    )
    .await;

    let masternode = setup_masternode_voting_identity(&mut platform, 0x7a3, platform_version);
    refuse_vote_towards(
        &mut platform,
        &contract,
        carol.0.id(),
        &masternode,
        platform_version,
    )
    .await;

    join(
        &platform,
        &contract,
        &carol,
        3,
        start + 120_000,
        &mut rng,
        platform_version,
    )
    .await;
    vote(
        &mut platform,
        &contract,
        ResourceVoteChoice::TowardsIdentity(carol.0.id()),
        &masternode,
        1,
        platform_version,
    )
    .await;
    let (_, _, tallies) = tallies_of(&platform, &contract, platform_version);
    assert!(tallies.contains(&(carol.0.id(), Some(1))));
}

/// Protocol version 13 keeps `validate_state` 0, which writes a vote towards the lock tree's
/// key into the lock tree. Pinned so the replay boundary stays explicit.
#[tokio::test]
async fn should_count_a_vote_towards_the_lock_key_as_lock_at_protocol_version_13() {
    let platform_version = PlatformVersion::get(13).expect("expected platform version 13");
    let mut platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(13)
        .build_with_mock_rpc()
        .set_genesis_state();
    let platform_state = platform.state.load();
    let (contender_1, contender_2, dpns_contract) = create_dpns_identity_name_contest(
        &mut platform,
        &platform_state,
        7,
        NAME,
        platform_version,
    )
    .await;
    perform_votes_multi(
        &mut platform,
        dpns_contract.as_ref(),
        vec![(
            ResourceVoteChoice::TowardsIdentity(Identifier::new(RESOURCE_LOCK_VOTE_TREE_KEY_U8_32)),
            1,
        )],
        NAME,
        10,
        None,
        platform_version,
    )
    .await;
    let (abstaining, locking, tallies) =
        tallies_of(&platform, dpns_contract.as_ref(), platform_version);
    assert_eq!(abstaining, Some(0));
    assert_eq!(locking, Some(1));
    assert_eq!(
        tallies,
        vec![(contender_1.id(), Some(0)), (contender_2.id(), Some(0))]
    );
}

/// [`setup`], with one more index on `domain`: the domains of a parent domain created in the
/// same ten minutes, in buckets that expire ten minutes after they start.
fn setup_with_an_expiring_index() -> (
    TempPlatform<MockCoreRPCLike>,
    &'static PlatformVersion,
    DataContract,
    StdRng,
) {
    let platform_version = PlatformVersion::latest();
    let mut platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(platform_version.protocol_version)
        .build_with_mock_rpc()
        .set_genesis_state();
    let mut rng = StdRng::seed_from_u64(0x9010_C41A);
    let owner = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let mut schema =
        json_document_to_json_value(NO_LOCKING_CONTRACT).expect("expected the contract fixture");
    schema["documentSchemas"]["domain"]["indices"]
        .as_array_mut()
        .expect("expected the domain indices")
        .push(json!({
            "name": "recentInParent",
            "properties": [{"$createdAt": "asc"}, {"normalizedParentDomainName": "asc"}],
            "timeRange": {"on": "$createdAt", "range": 600, "step": 600, "ttl": 600}
        }));
    let mut contract =
        DataContract::from_json(schema, true, platform_version).expect("expected a valid contract");
    contract.set_owner_id(owner.0.id());
    platform
        .drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            None,
            None,
            platform_version,
        )
        .expect("expected to apply the contract");
    (platform, platform_version, contract, rng)
}

/// A winner is inserted when its contest ends, with the `$createdAt` it joined with. By then
/// the bucket of an expiring time range index that timestamp falls in has expired, and here
/// it still holds the entry of a domain outside the contest, registered a minute after the
/// winner joined. The award is the write that drops the bucket, and it writes the winner no
/// entry there.
#[tokio::test]
async fn should_award_a_winner_whose_time_range_bucket_has_expired() {
    let (mut platform, platform_version, contract, mut rng) = setup_with_an_expiring_index();
    let (join_window, _) = windows(&platform, platform_version);
    let alice = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    let bob = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
    // The start of a bucket, long after the first one.
    let bucket_start: TimestampMillis = 600_000 * 1_000;
    let start = join(
        &platform,
        &contract,
        &alice,
        1,
        bucket_start + 10_000,
        &mut rng,
        platform_version,
    )
    .await;
    assert_eq!(
        end_dates(&platform, platform_version),
        vec![(start + join_window, vote_poll(&contract))]
    );
    // A label the contest rules do not match: its domain is registered at once.
    join_contest_for(
        &platform,
        &contract,
        "a-name-nobody-contests",
        &bob,
        2,
        bucket_start + 70_000,
        &mut rng,
        platform_version,
    )
    .await;
    assert_eq!(
        end_dates(&platform, platform_version),
        vec![(start + join_window, vote_poll(&contract))]
    );

    end_polls_at(&platform, start + join_window, 11, platform_version);

    assert_eq!(
        winner(&platform, &contract, platform_version),
        Some(alice.0.id())
    );
    // The end of that block drops the buckets that expired by then, the winner's among
    // them, which its insert wrote no entry in.
    let transaction = platform.drive.grove.start_transaction();
    platform
        .drain_expired_time_range_windows(
            &BlockInfo::default_with_time(start + join_window),
            &transaction,
            platform_version,
        )
        .expect("expected the block end to remove expired windows");
    platform
        .drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .expect("expected to commit the block end");
    // Nothing the block dropped was written again: all of it is reclaimed.
    let report = platform
        .drive
        .grove
        .flush_pending_prefix_drops(&platform_version.drive.grove_version)
        .expect("expected to reclaim the dropped buckets");
    assert_eq!(report.skipped_live, 0);
    assert!(report.reclaimed_records > 0);
}
