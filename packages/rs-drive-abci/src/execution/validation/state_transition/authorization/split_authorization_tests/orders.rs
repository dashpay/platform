//! Orders of blocks: what goes into one, whether to vote for it, and the block that comes of it.

mod batches;
mod deletions;
mod expiry;

use super::proposals::{finalize, prepare, process_at, ready};
use super::*;
use crate::abci::app::ConsensusAbciApplication;
use crate::abci::AbciResponseInfoGetter;
use crate::execution::engine::order_rules::tests::{
    asked, check as check_transaction, choices_from, choose, choose_for, choose_from, cost,
    cost_limit, decoded, first_of, load_of, order_and_run, pick, picks, refusal, run_cost,
    standing, standing_of, Few,
};
use crate::execution::engine::order_rules::{
    Bill, BlockOrder, EarlierOrders, OrderChoice, Party, RanOrder, Standing,
};
use crate::execution::platform_events::state_transition_processing::test_fault_injection;
use crate::execution::validation::state_transition::check_tx_verification::cost_of_a_contract;
use crate::execution::validation::state_transition::processor::v1::tests::{withdrawal, Sender};
use crate::execution::validation::state_transition::state_transitions::tests::create_token_contract_with_owner_identity;
use crate::execution::validation::state_transition::state_transitions::tests::setup_add_key_to_identity;
use crate::platform_types::block_proposal::{NextTransaction, OrderedRun, OrderedRunEnd};
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::test::helpers::fast_forward_to_block::fast_forward_to_block;
use dpp::address_funds::{AddressFundsFeeStrategyStep, AddressWitness, PlatformAddress};
use dpp::consensus::basic::state_transition::StateTransitionTakesTooLongError;
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::state::identity::IdentityInsufficientBalanceError;
use dpp::consensus::ConsensusError;
use dpp::dashcore::hashes::Hash;
use dpp::dashcore::{BlockHash, ChainLock, Network, OutPoint, PrivateKey, Txid};
use dpp::data_contract::associated_token::token_configuration::TokenConfiguration;
use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::group::v0::GroupV0;
use dpp::data_contract::group::Group;
use dpp::data_contract::schema::DataContractSchemaMethodsV0;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::DataContract;
use dpp::document::{Document, DocumentV0, DocumentV0Setters};
use dpp::fee::Credits;
use dpp::group::{GroupStateTransitionInfo, GroupStateTransitionInfoStatus};
use dpp::identity::accessors::IdentitySettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::identity::Identity;
use dpp::prelude::{AssetLockProof, IdentityNonce};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::address_funding_from_asset_lock_transition::v0::AddressFundingFromAssetLockTransitionV0;
use dpp::state_transition::address_funding_from_asset_lock_transition::AddressFundingFromAssetLockTransition;
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransition, DocumentDeleteTransition,
};
use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
use dpp::state_transition::batch_transition::document_create_transition::v0::v0_methods::DocumentCreateTransitionV0Methods;
use dpp::state_transition::batch_transition::document_delete_transition::DocumentDeleteTransitionV0;
use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use dpp::state_transition::batch_transition::methods::v1::DocumentsBatchTransitionMethodsV1;
use dpp::state_transition::batch_transition::BatchTransitionV1;
use dpp::state_transition::contract_user_moderation_transition::v0::ContractUserModerationTransitionV0;
use dpp::state_transition::contract_user_moderation_transition::{
    ContractUserModerationAction, ContractUserModerationTransition,
};
use dpp::state_transition::data_contract_create_transition::methods::DataContractCreateTransitionMethodsV0;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::state_transition::data_contract_update_transition::methods::DataContractUpdateTransitionMethodsV0;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
use dpp::state_transition::identity_key_limits_update_transition::v0::IdentityKeyLimitsUpdateTransitionV0;
use dpp::state_transition::identity_key_limits_update_transition::IdentityKeyLimitsUpdateTransition;
use dpp::state_transition::identity_topup_transition::methods::IdentityTopUpTransitionMethodsV0;
use dpp::state_transition::identity_topup_transition::v0::IdentityTopUpTransitionV0;
use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
use dpp::state_transition::identity_update_transition::methods::IdentityUpdateTransitionMethodsV0;
use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::state_transition::masternode_vote_transition::v0::MasternodeVoteTransitionV0;
use dpp::state_transition::masternode_vote_transition::MasternodeVoteTransition;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::v1::{
    PrivateDocumentCreateFromShieldedPoolTransitionV1, PrivateDocumentEntriesTarget,
};
use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use dpp::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::v0::TokenPurchaseFromShieldedPoolTransitionV0;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::TokenPurchaseFromShieldedPoolTransition;
use dpp::tests::fixtures::{get_dashpay_contract_fixture, instant_asset_lock_proof_fixture};
use dpp::util::hash::hash_single;
use dpp::util::ml_dsa_65_ecdsa_p384::SIGNATURE_SIZE;
use dpp::voting::vote_choices::resource_vote_choice::ResourceVoteChoice;
use dpp::voting::vote_polls::contested_document_resource_vote_poll::ContestedDocumentResourceVotePoll;
use dpp::voting::vote_polls::VotePoll;
use dpp::voting::votes::resource_vote::v0::ResourceVoteV0;
use dpp::voting::votes::resource_vote::ResourceVote;
use dpp::voting::votes::Vote;
use drive::cache::DataContractCache;
use drive::drive::contract::DataContractFetchInfo;
use drive::drive::document::expiration::pricing::document_type_weighted_index_levels;
use drive::util::object_size_info::{DocumentAndContractInfo, DocumentInfo, OwnedDocumentInfo};
use rand::rngs::StdRng;
use rand::SeedableRng;
use serde_json::json;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tenderdash_abci::proto::abci::response_process_proposal::ProposalStatus;
use tenderdash_abci::proto::abci::tx_record::TxAction;
use tenderdash_abci::proto::abci::{
    RequestExtendVote, RequestProcessProposal, ResponsePrepareProposal,
};
use tenderdash_abci::Application;

type App<'a> = ConsensusAbciApplication<'a, MockCoreRPCLike>;

/// The priority of what takes nearly all the time that an order may, or more.
const FOR_FEW_ORDERS: i64 = i64::MIN + 1;

const NOTHING: BTreeSet<usize> = BTreeSet::new();

fn go_on(_: usize) -> NextTransaction {
    NextTransaction::Run
}

fn complete(
    app: &App<'_>,
    order: &RequestProcessProposal,
    without: &BTreeSet<usize>,
    next: &dyn Fn(usize) -> NextTransaction,
) -> Result<ResponsePrepareProposal, Error> {
    app.complete_order(prepare(order, i64::MAX), None, OrderedRun { without, next })
}

/// The places of the transactions that a block has.
fn kept(response: &ResponsePrepareProposal) -> Vec<usize> {
    let records = response.tx_records.iter().enumerate();
    let kept = records.filter(|(_, record)| record.action() == TxAction::Unmodified);
    kept.map(|(place, _)| place).collect()
}

/// The block that has only some transactions of an order.
fn only(order: &RequestProcessProposal, places: &[usize]) -> RequestProcessProposal {
    RequestProcessProposal {
        txs: places.iter().map(|at| order.txs[*at].clone()).collect(),
        hash: vec![9; 32],
        ..order.clone()
    }
}

fn check(app: &App<'_>, block: &RequestProcessProposal) -> (ProposalStatus, Vec<u8>) {
    let run = OrderedRun {
        without: &NOTHING,
        next: &go_on,
    };
    let response = app.check_ordered_block(block.clone(), run).unwrap();
    (response.status(), response.app_hash)
}

async fn payment(
    from: &Sender,
    to: Identifier,
    amount: Credits,
    nonce: IdentityNonce,
) -> RawStateTransition {
    let key = &from.transfer_key;
    let transfer = transfer(
        from.identity.id(),
        to,
        amount,
        nonce,
        key.id(),
        &from.signer,
        key,
    );
    legacy(transfer.await)
}

fn legacy(transition: StateTransition) -> RawStateTransition {
    RawStateTransition {
        transaction: transition.serialize_to_bytes().unwrap(),
        witness: None,
    }
}

/// Three payments, the second of which nobody can pay as it uses the first one's nonce again.
async fn payments(p: &mut Platform) -> RequestProcessProposal {
    let owner = sender(p, 45, dash_to_credits!(5.0));
    let to = sender(p, 60, dash_to_credits!(1.0)).identity.id();
    let mut raw = Vec::new();
    for (amount, nonce) in [(1_000_000, 1), (2_000_000, 1), (3_000_000, 2)] {
        raw.push(payment(&owner, to, amount, nonce).await);
    }
    process_at(&raw, VERSION)
}

#[tokio::test]
async fn should_build_the_block_of_an_order_as_a_proposer_would() {
    let mut p = platform();
    let order = payments(&mut p).await;
    ready(&mut p, VERSION);
    let app = ConsensusAbciApplication::new(&p.platform);
    let built = complete(&app, &order, &NOTHING, &go_on).unwrap();
    assert_eq!(kept(&built), [0, 2]);
    let proposed = app.prepare_proposal(prepare(&order, i64::MAX)).unwrap();
    assert_eq!(kept(&proposed), [0, 2]);
    assert_eq!(built.app_hash, proposed.app_hash);
    assert_eq!(built.tx_results, proposed.tx_results);

    let block = only(&order, &[0, 2]);
    let accepted = (ProposalStatus::Accept, built.app_hash);
    assert_eq!(check(&app, &block), accepted);
    let serial = app.process_proposal(block).unwrap();
    assert_eq!((serial.status(), serial.app_hash), accepted);
    assert_eq!(check(&app, &order).0, ProposalStatus::Reject);
}

#[tokio::test]
async fn should_build_the_same_block_whatever_the_settings_of_a_node_are() {
    let mut p = platform();
    let order = payments(&mut p).await;
    ready(&mut p, VERSION);
    p.config.abci.proposer_tx_processing_time_limit = Some(0);
    let app = ConsensusAbciApplication::new(&p.platform);
    let built = complete(&app, &order, &NOTHING, &|_| {
        std::thread::sleep(std::time::Duration::from_millis(2));
        NextTransaction::Run
    });
    assert_eq!(kept(&built.unwrap()), [0, 2]);
}

#[tokio::test]
async fn should_leave_out_what_it_is_told_to_and_end_early() {
    let mut p = platform();
    let order = payments(&mut p).await;
    ready(&mut p, VERSION);
    let app = ConsensusAbciApplication::new(&p.platform);
    let hash = |places: &[usize]| {
        let (status, hash) = check(&app, &only(&order, places));
        assert_eq!(status, ProposalStatus::Accept);
        hash
    };
    // The second one can be paid without the first.
    let without_first = complete(&app, &order, &BTreeSet::from([0]), &go_on).unwrap();
    assert_eq!(kept(&without_first), [1, 2]);
    assert_eq!(without_first.app_hash, hash(&[1, 2]));

    let cut = complete(&app, &order, &NOTHING, &|place| match place {
        0 => NextTransaction::Run,
        1 => NextTransaction::Finish,
        3 => NextTransaction::Run,
        _ => panic!("the run is over"),
    });
    let cut = cut.unwrap();
    assert_eq!(kept(&cut), [0]);
    assert_eq!(cut.app_hash, hash(&[0]));

    let asked = RefCell::new(Vec::new());
    let ask = |place| {
        asked.borrow_mut().push(place);
        NextTransaction::Run
    };
    complete(&app, &order, &BTreeSet::from([1]), &ask).unwrap();
    assert_eq!(
        asked.take(),
        [0, 2, 3],
        "the last one is for what comes after"
    );
    let nothing = complete(&app, &order, &BTreeSet::from([0, 1, 2]), &ask).unwrap();
    assert!(asked.take().is_empty());
    assert_eq!(kept(&nothing), [] as [usize; 0]);
    assert_eq!(nothing.app_hash, hash(&[]));
}

#[tokio::test]
async fn should_start_anew_after_a_run_that_was_called_off() {
    let mut p = platform();
    let order = payments(&mut p).await;
    ready(&mut p, VERSION);
    let app = ConsensusAbciApplication::new(&p.platform);
    let stop = |place| match place {
        2 => NextTransaction::Stop,
        _ => NextTransaction::Run,
    };
    let is_stopped = |error: Error| {
        matches!(
            error,
            Error::Execution(ExecutionError::OrderedRunEnded(OrderedRunEnd::Stopped))
        )
    };
    let expected = complete(&app, &order, &NOTHING, &go_on).unwrap();
    assert!(is_stopped(
        complete(&app, &order, &NOTHING, &stop).unwrap_err()
    ));
    assert_eq!(complete(&app, &order, &NOTHING, &go_on).unwrap(), expected);
    let run = OrderedRun {
        without: &NOTHING,
        next: &|_| NextTransaction::Stop,
    };
    let block = only(&order, &[0, 2]);
    // The last run made that block, which need not run again.
    check(&app, &only(&order, &[0]));
    assert!(is_stopped(
        app.check_ordered_block(block.clone(), run).unwrap_err()
    ));
    assert_eq!(check(&app, &block).1, expected.app_hash);
}

#[tokio::test]
async fn should_not_leave_out_what_only_this_node_cannot_run() {
    let mut p = platform();
    let mut order = payments(&mut p).await;
    let owner = sender(&mut p, 80, dash_to_credits!(1.0)).identity.id();
    let top_up = IdentityTopUpTransition::V0(IdentityTopUpTransitionV0 {
        asset_lock_proof: AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 1,
            out_point: OutPoint {
                txid: Txid::from_byte_array([4; 32]),
                vout: 0,
            },
        }),
        identity_id: owner,
        user_fee_increase: 0,
        signature: vec![1; 65].into(),
    });
    order.txs[1] = legacy(top_up.into()).transaction;
    let is_behind = Arc::new(AtomicBool::new(true));
    let state = is_behind.clone();
    p.core_rpc = MockCoreRPCLike::new();
    p.core_rpc
        .expect_get_credit_pool_balance()
        .returning(|_| Ok(1_000_000_000_000_000));
    p.core_rpc
        .expect_get_coinbase_payload_version()
        .returning(|_| Ok(Some(3)));
    p.core_rpc
        .expect_get_block_hash()
        .returning(move |_| match state.load(Ordering::Relaxed) {
            true => Err(dpp::dashcore_rpc::Error::UnexpectedStructure("behind".to_string()).into()),
            false => Ok(BlockHash::all_zeros()),
        });
    ready(&mut p, VERSION);
    let is_down = Arc::new(AtomicBool::new(true));
    let state = is_down.clone();
    p.core_rpc
        .expect_get_optional_transaction_extended_info()
        .returning(move |_| match state.load(Ordering::Relaxed) {
            true => Err(dpp::dashcore_rpc::Error::UnexpectedStructure("down".to_string()).into()),
            false => Ok(None),
        });
    let app = ConsensusAbciApplication::new(&p.platform);
    let error = complete(&app, &order, &NOTHING, &go_on).unwrap_err();
    assert!(
        matches!(
            error,
            Error::Execution(ExecutionError::OrderedRunEnded(OrderedRunEnd::Failed(1)))
        ),
        "{error}"
    );
    is_down.store(false, Ordering::Relaxed);
    let error = complete(&app, &order, &NOTHING, &go_on).unwrap_err();
    assert!(
        error.is_local_failure(),
        "it can be in a block to come: {error}"
    );
    is_behind.store(false, Ordering::Relaxed);
    let built = complete(&app, &order, &NOTHING, &go_on).unwrap();
    assert_eq!(kept(&built), [0, 2], "no such transaction exists anywhere");
}

#[tokio::test]
async fn should_wait_until_dash_core_knows_the_chain_lock_of_an_order() {
    let mut p = platform();
    let order = payments(&mut p).await;
    ready(&mut p, VERSION);
    p.core_rpc.expect_submit_chain_lock().returning(|_| Ok(1));
    let app = ConsensusAbciApplication::new(&p.platform);
    let run = OrderedRun {
        without: &NOTHING,
        next: &go_on,
    };
    let result = app.complete_order(prepare(&order, i64::MAX), Some(chain_lock(2)), run);
    assert!(result.unwrap_err().is_local_failure());
}

#[tokio::test]
async fn should_commit_a_build_in_the_round_that_decided_it() {
    let mut p = platform();
    let order = payments(&mut p).await;
    ready(&mut p, VERSION);
    let app = ConsensusAbciApplication::new(&p.platform);
    let built = complete(&app, &order, &NOTHING, &go_on).unwrap();
    for one in &order.txs {
        p.bills.insert(hash_single(one), Bill::default(), || true);
    }
    let block = RequestProcessProposal {
        round: 2,
        ..only(&order, &[0, 2])
    };
    assert!(app.adopt_block(&only(&order, &[0])).is_err());
    app.adopt_block(&block).unwrap();
    app.extend_vote(RequestExtendVote {
        hash: block.hash.clone(),
        height: block.height,
        round: 2,
    })
    .unwrap();
    let mut decided = finalize(&p, &block, built.app_hash.clone());
    decided.round = 2;
    app.finalize_block(decided).unwrap();
    let state = p.state.load();
    assert_eq!(
        state.last_committed_block_app_hash().unwrap().to_vec(),
        built.app_hash
    );
    let has_bill = |one: &Vec<u8>| p.bills.get(&hash_single(one)).is_some();
    let has_bill: Vec<_> = order.txs.iter().map(has_bill).collect();
    assert_eq!(has_bill, [false, true, false], "what ran costs nobody more");
}

/// Its bill would count for what somebody orders again.
#[tokio::test]
async fn should_not_keep_the_bill_of_a_transaction_that_ran_while_it_was_checked() {
    let mut p = platform();
    let order = payments(&mut p).await;
    ready(&mut p, VERSION);
    let app = ConsensusAbciApplication::new(&p.platform);
    let built = complete(&app, &order, &NOTHING, &go_on).unwrap();
    let height = || p.committed_block_height_guard.load(Ordering::Relaxed);
    let end_check = |one: &[u8], began: u64| {
        p.standing(one, Some(Bill::default()), began, PlatformVersion::latest())
            .unwrap();
        p.bills.get(&hash_single(one)).is_some()
    };
    let [ran, waits] = [&order.txs[0], &order.txs[1]];
    let began = height();
    assert!(end_check(ran, began));

    let block = only(&order, &[0, 2]);
    app.adopt_block(&block).unwrap();
    app.extend_vote(RequestExtendVote {
        hash: block.hash.clone(),
        height: block.height,
        round: block.round,
    })
    .unwrap();
    app.finalize_block(finalize(&p, &block, built.app_hash))
        .unwrap();

    assert_ne!(height(), began);
    assert!(!end_check(ran, began), "the block has forgotten it");
    assert!(!end_check(waits, began), "it is checked again");
    assert!(end_check(waits, height()));
}

fn chain_lock(block_height: u32) -> ChainLock {
    ChainLock {
        block_height,
        block_hash: BlockHash::from_byte_array([block_height as u8; 32]),
        signature: [block_height as u8; 96].into(),
    }
}

fn order(transactions: &[Vec<u8>]) -> BlockOrder<'_> {
    BlockOrder {
        protocol_version: PlatformVersion::latest().protocol_version,
        core_height: 1,
        transactions,
        witnesses: &[],
    }
}

fn bytes(raw: Vec<RawStateTransition>) -> Vec<Vec<u8>> {
    raw.into_iter().map(|one| one.transaction).collect()
}

#[tokio::test]
async fn should_vote_only_for_orders_with_a_chain_lock_that_dash_core_takes() {
    let mut p = platform();
    p.core_rpc
        .expect_verify_chain_lock()
        .returning(|lock| match lock.block_height {
            2 => Ok(true),
            3 => Ok(false),
            _ => Err(dpp::dashcore_rpc::Error::UnexpectedStructure("down".to_string()).into()),
        });
    let votes = |height| {
        let lock = chain_lock(height);
        p.check_order(&p.core_rpc, order(&[]), Some(&lock)).unwrap()
    };
    assert!(votes(2));
    assert!(!votes(3), "Dash Core refuses it");
    assert!(!votes(4), "Dash Core cannot say");
    assert!(!votes(1), "it is not newer than the last one");
    assert!(p.check_order(&p.core_rpc, order(&[]), None).unwrap());
}

#[tokio::test]
async fn should_vote_only_for_orders_of_transitions_that_run_in_time() {
    let mut p = platform();
    let owner = sender(&mut p, 45, dash_to_credits!(5.0));
    let to = sender(&mut p, 60, dash_to_credits!(1.0)).identity.id();
    let good = payment(&owner, to, 1_000_000, 1).await.transaction;
    let votes = |transactions: &[Vec<u8>]| {
        p.check_order(&p.core_rpc, order(transactions), None)
            .unwrap()
    };
    assert!(votes(&[good.clone()]));
    // This looks only at the bytes: that it cannot be paid twice is found when the block runs.
    assert!(votes(&[good.clone(), good.clone()]));
    assert!(!votes(&[good.clone(), b"nothing".to_vec()]));
    let mut longer = good.clone();
    longer.push(0);
    assert!(!votes(&[longer]));
    let nothing = payment(&owner, to, 0, 1).await.transaction;
    assert!(!votes(&[nothing]), "its structure is not good");
    let limit = PlatformVersion::latest().consensus.ordering.unwrap().costs;
    let count = (limit.limit / (limit.transition + limit.kilobyte)) as usize;
    assert!(votes(&vec![good.clone(); count]));
    assert!(!votes(&vec![good; count + 1]));
}

#[tokio::test]
async fn should_order_only_what_can_run_after_the_orders_before() {
    let mut p = platform();
    let rich = sender(&mut p, 45, dash_to_credits!(5.0));
    let poor = sender(&mut p, 60, 1_000_000_000);
    let to = rich.identity.id();
    p.core_rpc
        .expect_get_best_chain_lock()
        .returning(|| Ok(chain_lock(2)));
    let picks = |offered: &[Vec<u8>], open: &[Vec<u8>], left_out: &[Vec<u8>]| {
        picks(&p, offered, open, left_out)
    };
    let from_rich = async |amount, nonce| payment(&rich, poor.identity.id(), amount, nonce).await;
    let from_poor = async |amount, nonce| payment(&poor, to, amount, nonce).await;

    let offered = bytes(vec![
        from_rich(1_000_000, 1).await,
        from_rich(2_000_000, 1).await,
        from_rich(3_000_000, 2).await,
    ]);
    assert_eq!(picks(&offered, &[], &[]), [true, false, true]);
    let open = [from_rich(4_000_000, 2).await.transaction];
    assert_eq!(picks(&offered, &open, &[]), [true, false, false]);

    // Each could be paid, and not all of them.
    let mut offered = Vec::new();
    for nonce in 1..=3 {
        offered.push(from_poor(400_000_000, nonce).await);
    }
    assert_eq!(picks(&bytes(offered), &[], &[]), [true, true, false]);

    // The keys of this identity are about to change.
    let update = legacy(update_adding(&rich, KeyType::ECDSA_SECP256K1, 1, 5, 90).await);
    let offered = bytes(vec![
        from_rich(1_000_000, 1).await,
        from_poor(1_000_000, 1).await,
    ]);
    assert_eq!(picks(&offered, &[update.transaction], &[]), [false, true]);
}

/// A platform with two payments of one identity and one of another. This node checked the last two.
async fn two_who_pay() -> (Platform, [Vec<u8>; 3]) {
    let mut p = platform();
    p.core_rpc
        .expect_get_best_chain_lock()
        .returning(|| Ok(chain_lock(2)));
    let to = sender(&mut p, 60, dash_to_credits!(1.0)).identity.id();
    let [one, other] = [45, 75].map(|seed| sender(&mut p, seed, dash_to_credits!(1.0)));
    let mut raw = Vec::new();
    for (from, nonce) in [(&one, 1), (&one, 2), (&other, 1)] {
        raw.push(payment(from, to, 1_000_000, nonce).await.transaction);
    }
    for one in &raw[1..] {
        assert_eq!(check_transaction(&p, one, false), (0, 0));
    }
    (p, raw.try_into().unwrap())
}

#[tokio::test]
async fn should_put_a_signer_last_when_something_of_it_was_left_out() {
    let (p, [left_out, next, other]) = two_who_pay().await;
    let left_out = vec![left_out];
    // Nobody checks the signatures in an order, so this one can be a forgery.
    assert_eq!(first_of(&p, &[&next, &other], &[], &left_out), 0);
    assert_eq!(check_transaction(&p, &left_out[0], false).0, 0);
    assert_eq!(first_of(&p, &[&next, &other], &[], &left_out), 1);
    assert_eq!(first_of(&p, &[&next], &[], &left_out), 0, "it still goes");
    let long_ago = |count| [left_out.clone(), vec![b"other".to_vec(); count]].concat();
    assert_eq!(first_of(&p, &[&next, &other], &[], &long_ago(255)), 1);
    assert_eq!(first_of(&p, &[&next, &other], &[], &long_ago(256)), 0);
}

/// A dishonest proposer can order again what ran long ago, or can never run any more.
#[tokio::test]
async fn should_not_blame_a_signer_for_what_cannot_run_any_more() {
    let (p, [old, next, other]) = two_who_pay().await;
    assert_eq!(check_transaction(&p, &old, false).0, 0);
    let first = || first_of(&p, &[&next, &other], &[], std::slice::from_ref(&old));
    assert_eq!(first(), 1);
    // Another transition used its nonce.
    p.drive
        .merge_identity_nonce(
            p.party(&old, &[]).unwrap().payer.unwrap(),
            1,
            &BlockInfo::default(),
            true,
            None,
            VERSION,
        )
        .unwrap();
    assert_eq!(first(), 0);
}

/// A sender can keep one of them from the next proposer, which then knows nothing of its cost.
#[tokio::test]
async fn should_put_a_signer_last_after_an_order_whose_cost_it_does_not_know() {
    let (p, [open, next, other]) = two_who_pay().await;
    assert_eq!(first_of(&p, &[&next, &other], &[&open], &[]), 1);
    assert_eq!(check_transaction(&p, &open, false).0, 0);
    assert_eq!(first_of(&p, &[&next, &other], &[&open], &[]), 0);
}

/// Its bill is gone then, and the state tells what its signer has left.
#[tokio::test]
async fn should_ask_nothing_of_an_order_whose_block_has_run() {
    let (p, [ran, next, other]) = two_who_pay().await;
    let last = p.committed_block_height_guard.load(Ordering::Relaxed);
    let earlier = EarlierOrders {
        open: &[&ran],
        left_out: &[],
    };
    for (height, first) in [(last + 1, 0), (last + 2, 1)] {
        let room = Few {
            count: 1,
            is_late: false,
        };
        let waiting: [&[u8]; 2] = [&next, &other];
        let choices = choose_for(&p, height, room, &waiting, earlier);
        assert_eq!(choices, [first], "{height}");
    }
}

/// It may wait there still, as nobody checked it again since.
#[tokio::test]
async fn should_not_order_what_uses_a_nonce_that_has_just_been_used() {
    let mut p = platform();
    p.core_rpc
        .expect_get_best_chain_lock()
        .returning(|| Ok(chain_lock(2)));
    let to = sender(&mut p, 60, dash_to_credits!(1.0)).identity.id();
    let one = sender(&mut p, 45, dash_to_credits!(1.0));
    let ran = payment(&one, to, 1_000_000, 1).await.transaction;
    let twin = payment(&one, to, 2_000_000, 1).await.transaction;
    assert_eq!(check_transaction(&p, &twin, false), (0, 0));
    let last = p.committed_block_height_guard.load(Ordering::Relaxed);
    let earlier = EarlierOrders {
        open: &[&ran],
        left_out: &[],
    };
    for height in [last + 1, last + 2] {
        let room = Few {
            count: 1,
            is_late: false,
        };
        let choices = choose_for(&p, height, room, &[&twin], earlier);
        assert!(choices.is_empty(), "{height}");
    }
}

/// Those that somebody pays for could take all the time to look at them.
#[tokio::test]
async fn should_look_at_doubtful_ones_when_most_of_the_time_is_over() {
    let (p, [doubtful, sure, _]) = two_who_pay().await;
    for (is_late, taken) in [(false, 1), (true, 0)] {
        let room = Few { count: 1, is_late };
        let waiting: [&[u8]; 2] = [&doubtful, &sure];
        let choices = choose(&p, room, &waiting, EarlierOrders::default());
        assert_eq!(choices, [taken]);
    }
}

/// However many somebody pays for, one of the others gets in: the one that waited longest, unless
/// something went wrong with its signer.
#[tokio::test]
async fn should_keep_a_place_for_a_small_transition_that_nobody_might_pay_for() {
    let mut p = platform_with_lock();
    let to = sender(&mut p, 60, dash_to_credits!(1.0)).identity.id();
    let rich = sender(&mut p, 45, dash_to_credits!(20.0));
    let sure = payments_of(&rich, to, 1..10).await;
    // These have hardly more than what is asked for.
    let contract = new_contract(&rich).await;
    let (of_a_contract, of_a_payment) = (asked(&p, &contract), asked(&p, &sure[0]));
    let owner = sender(&mut p, 120, of_a_contract);
    let mut doubtful = vec![new_contract(&owner).await];
    let mut left_out = Vec::new();
    let mut signers = vec![owner.identity.id()];
    for seed in [75, 90] {
        let poor = sender(&mut p, seed, 2 * of_a_payment);
        let mut two = payments_of(&poor, to, 1..3).await;
        left_out.extend(two.pop());
        doubtful.extend(two);
        signers.push(poor.identity.id());
    }
    for one in &sure {
        assert_eq!(check_transaction(&p, one, false), (0, 0));
    }
    for one in doubtful.iter().chain(&left_out) {
        assert_eq!(check_transaction(&p, one, false), (0, i64::MIN));
    }
    // A contract would take too much of an order.
    let parties: Vec<_> = doubtful
        .iter()
        .map(|one| p.party(one, &[]).unwrap())
        .collect();
    let signers = signers.iter().map(|signer| Some(signer.to_buffer()));
    let expected = signers.zip([false, true, true]);
    let expected = expected.map(|(signer, may_have_place)| Party {
        payer: signer,
        signer,
        may_have_place,
    });
    assert_eq!(parties, expected.collect::<Vec<_>>());

    let [contract, one, other] = [0, 1, 2].map(|index| doubtful[index].as_slice());
    let next = p.state.load().last_committed_block_height() + 1;
    let choose = |count, last: &[(&[u8], bool)], left_out: &[Vec<u8>]| {
        let waiting = sure.iter().map(|one| (one.as_slice(), false));
        let waiting: Vec<_> = waiting.chain(last.iter().copied()).collect();
        let room = Few {
            count,
            is_late: false,
        };
        let earlier = EarlierOrders {
            open: &[],
            left_out,
        };
        let taken = choose_from(&p, next, room, &waiting, earlier).into_iter();
        let of_last = taken.filter_map(|index| index.checked_sub(sure.len()));
        of_last.collect::<Vec<_>>()
    };
    let unknown = [(contract, false), (one, false), (other, false)];
    let known = [(contract, true), (one, true), (other, true)];
    assert_eq!(choose(8, &unknown, &[]), [] as [usize; 0]);
    assert_eq!(choose(8, &known, &[]), [1]);
    assert_eq!(choose(8, &known, &left_out[..1]), [2]);
    assert_eq!(choose(8, &known, &left_out), [1], "both are to blame");
    assert_eq!(choose(8, &known[1..2], &doubtful[1..2]), [] as [usize; 0]);
    // Nobody looks for one in the time of those who pay.
    let late = Few {
        count: 8,
        is_late: true,
    };
    let waiting: Vec<_> = sure.iter().map(|one| (one.as_slice(), false)).collect();
    let waiting = [&waiting[..], &known].concat();
    let taken = choose_from(&p, next, late, &waiting, EarlierOrders::default());
    assert_eq!(taken, (0..8).collect::<Vec<_>>());
    // Whoever pays has to keep a short order going.
    assert_eq!(choose(7, &known, &[]), [] as [usize; 0]);

    // With more room the contract goes too, though it is larger than their share. Then it is alone,
    // or with the one that has the place.
    assert_eq!(choose(12, &known, &[]), [0, 1]);
    assert_eq!(choose(12, &unknown, &[]), [0]);
    let small_first = [(one, false), (other, false), (contract, false)];
    assert_eq!(choose(12, &small_first, &[]), [0, 1]);
    // Its signer had its turn with that.
    let second = left_out[0].as_slice();
    let two_of_one = [(one, true), (second, true), (other, true)];
    assert_eq!(choose(11, &two_of_one, &[]), [0, 2]);
    // Without a place too, whoever is to blame comes last.
    assert_eq!(choose(10, &small_first[..2], &left_out[..1]), [1]);
}

/// It would be looked at for the place again and again.
#[tokio::test]
async fn should_put_behind_all_what_cannot_have_the_place_as_it_cannot_run() {
    let mut p = platform_with_lock();
    let to = sender(&mut p, 60, dash_to_credits!(1.0)).identity.id();
    let rich = sender(&mut p, 45, dash_to_credits!(20.0));
    let sure = payments_of(&rich, to, 1..10).await;
    let of_a_payment = asked(&p, &sure[0]);
    let poor = sender(&mut p, 75, of_a_payment + 1_000_000);
    let open = payment(&poor, to, 1_000_000, 1).await.transaction;
    let twin = payment(&poor, to, 2_000_000, 1).await.transaction;
    for one in sure.iter().chain([&open, &twin]) {
        assert_eq!(check_transaction(&p, one, false).0, 0);
    }
    let waiting = sure.iter().map(|one| (one.as_slice(), false));
    let waiting: Vec<_> = waiting.chain([(twin.as_slice(), true)]).collect();
    let earlier = EarlierOrders {
        open: &[&open],
        left_out: &[],
    };
    let room = Few {
        count: 8,
        is_late: false,
    };
    let next = p.state.load().last_committed_block_height() + 2;
    let choices = choices_from(&p, next, room, &waiting, earlier);
    assert_eq!(choices[8..], [OrderChoice::Later, OrderChoice::Refused]);
}

/// The place counts in what doubtful ones may cost together, and whoever pays leaves room for it.
#[tokio::test]
async fn should_count_the_kept_place_in_the_cost_of_an_order() {
    let mut p = platform_with_lock();
    let to = sender(&mut p, 60, dash_to_credits!(1.0)).identity.id();
    let costs = PlatformVersion::latest().consensus.ordering.unwrap().costs;
    let fitting = (costs.limit / (costs.transition + costs.kilobyte)) as usize;
    let mut sure = Vec::new();
    for seed in 0..10 {
        let rich = sender(&mut p, 100 + 15 * seed, dash_to_credits!(5.0));
        sure.extend(payments_of(&rich, to, 1..23).await);
    }
    assert!(sure.len() > fitting);
    for one in &sure {
        assert_eq!(check_transaction(&p, one, false), (0, 0));
    }
    let mut doubtful = Vec::new();
    let of_a_payment = asked(&p, &sure[0]);
    for seed in 0..fitting as u64 / 8 + 5 {
        let poor = sender(&mut p, 1000 + 10 * seed, of_a_payment);
        doubtful.extend(payments_of(&poor, to, 1..2).await);
    }
    for one in &doubtful {
        assert_eq!(check_transaction(&p, one, false), (0, i64::MIN));
    }
    let next = p.state.load().last_committed_block_height() + 1;
    let taken = |sure: &[Vec<u8>], has_place| {
        let last = doubtful.iter().map(|one| (one.as_slice(), has_place));
        let waiting = sure.iter().map(|one| (one.as_slice(), false));
        let room = Few {
            count: usize::MAX,
            is_late: false,
        };
        let waiting: Vec<_> = waiting.chain(last).collect();
        let taken = choose_from(&p, next, room, &waiting, EarlierOrders::default());
        let of_sure = taken.iter().filter(|index| **index < sure.len()).count();
        (of_sure, taken.len() - of_sure)
    };
    assert_eq!(taken(&sure, false), (fitting, 0));
    assert_eq!(taken(&sure, true), (fitting - 1, 1));
    for has_place in [false, true] {
        assert_eq!(taken(&[], has_place), (0, fitting / 8));
    }
}

/// These hide who sent them, and still make a block load the contracts that they name.
#[test]
fn should_count_the_contracts_that_shielded_transitions_name() {
    let p = platform();
    let contract = get_dashpay_contract_fixture(None, 1, VERSION.protocol_version);
    let contract = contract.data_contract_owned();
    p.drive
        .insert_contract(&contract, BlockInfo::default(), true, None, VERSION)
        .unwrap();
    let known = contract.id();
    let read = |transition: StateTransition| {
        let transaction = transition.serialize_to_bytes().unwrap();
        run_cost(&p, &transaction).read
    };
    let documents = |named: &[Identifier]| {
        let target = |id: &Identifier| PrivateDocumentEntriesTarget {
            data_contract_id: *id,
            document_type_name: "note".to_string(),
            bucket: 0,
            entries: Vec::new(),
        };
        let transition = PrivateDocumentCreateFromShieldedPoolTransitionV1 {
            targets: named.iter().map(target).collect(),
            actions: Vec::new(),
            value_balance: 0,
            anchor: [0; 32],
            proof: Vec::new(),
            binding_signature: [0; 64],
        };
        read(PrivateDocumentCreateFromShieldedPoolTransition::V1(transition).into())
    };
    let purchase = TokenPurchaseFromShieldedPoolTransitionV0 {
        data_contract_id: known,
        token_contract_position: 0,
        token_id: Identifier::default(),
        token_count: 1,
        total_agreed_price: 1,
        token_actions: Vec::new(),
        token_anchor: [0; 32],
        token_proof: Vec::new(),
        token_binding_signature: [0; 64],
        fee_actions: Vec::new(),
        fee_anchor: [0; 32],
        fee_proof: Vec::new(),
        fee_binding_signature: [0; 64],
        credit_amount: 1,
    };
    let loaded = read(TokenPurchaseFromShieldedPoolTransition::V0(purchase).into());
    assert!(loaded > 0);
    let costs = PlatformVersion::latest().consensus.ordering.unwrap().costs;
    let each = u64::from(costs.contract_loaded);
    assert_eq!(documents(&[known]), loaded + each);
    assert_eq!(documents(&[known, known]), loaded + each);
    let unknown = Identifier::from([9; 32]);
    assert_eq!(documents(&[known, unknown]), loaded + 2 * each);
}

/// How long a string takes to check follows from its size and from the pattern of its type.
#[tokio::test]
async fn should_count_what_it_takes_to_check_strings_against_patterns() {
    let version = PlatformVersion::latest();
    let mut p = platform_with_lock();
    let who = sender(&mut p, 45, dash_to_credits!(5.0));
    let text = |position: u8, pattern: Option<&str>| {
        let mut text = json!({ "type": "string", "maxLength": 5000, "position": position });
        if let Some(pattern) = pattern {
            text["pattern"] = pattern.into();
        }
        text
    };
    let schema = |held| {
        json!({
            "type": "object", "documentsMutable": true,
            "properties": {
                "held": held,
                "free": text(1, None),
                "words": {
                    "type": "array", "maxItems": 3, "position": 2,
                    "items": { "type": "string", "maxLength": 10 },
                },
                "numbers": {
                    "type": "array", "maxItems": 9, "position": 3,
                    "items": { "type": "integer", "minimum": 0, "maximum": 9 },
                },
            },
            "additionalProperties": false,
        })
    };
    let (short, long) = ("^[a-z]{0,9}[a-z]*$", "^[a-z]{1,860}[a-z]*$");
    let mut chain = text(0, Some(short));
    chain["$ref"] = "#/$defs/long".into();
    let mut written = schema(text(0, None));
    for number in 0..16 {
        let mut copy = text(4 + number, Some(short));
        copy["generatedFrom"] =
            json!({ "function": "sys.stringTransformations.lowercase", "params": ["held"] });
        written["properties"][format!("copy{number}")] = copy;
    }
    let content = json!({
        "$formatVersion": "1",
        "id": Identifier::from([1; 32]),
        "ownerId": who.identity.id(),
        "version": 1,
        "schemaDefs": { "long": text(0, Some(long)) },
        "documentSchemas": {
            "none": schema(text(0, None)),
            "short": schema(text(0, Some(short))),
            "long": schema(text(0, Some(long))),
            "chain": schema(chain),
            "written": written,
        },
    });
    let contract = DataContract::from_json(content, true, version).unwrap();
    p.drive
        .insert_contract(&contract, BlockInfo::default(), true, None, version)
        .unwrap();
    let read = async |name: &str, length: usize| {
        let document_type = contract.document_type_for_name(name).unwrap();
        let entropy = [7; 32];
        let word = Value::Text("a".repeat(length));
        let mut document: Document = DocumentV0 {
            owner_id: who.identity.id(),
            properties: BTreeMap::from([("held".to_string(), word)]),
            ..Default::default()
        }
        .into();
        document
            .set_id_for_creation(document_type, &entropy, 1, version)
            .unwrap();
        let create = BatchTransition::new_document_creation_transition_from_document(
            document,
            document_type,
            entropy,
            &who.critical_key,
            1,
            0,
            None,
            &who.signer,
            version,
            None,
        );
        let mut create = create.await.unwrap();
        // What the block generates is only sent by clients that do it themselves.
        if let StateTransition::Batch(BatchTransition::V1(batch)) = &mut create {
            for one in &mut batch.transitions {
                if let BatchedTransition::Document(DocumentTransition::Create(create)) = one {
                    create
                        .data_mut()
                        .retain(|name, _| !name.starts_with("copy"));
                }
            }
        }
        let create = create.serialize_to_bytes().unwrap();
        run_cost(&p, &create).read
    };
    let costs = version.consensus.ordering.unwrap().costs;
    // A thousand characters against the states of the pattern and any pattern's 130 steps.
    let usual = |states: u64| (states + 130) * u64::from(costs.pattern_steps);
    let (short, long) = (usual(22), usual(1_723));
    assert_eq!(read("none", 4_000).await, read("none", 0).await);
    // What each document is stated to cost covers the contract, but no strings.
    assert_eq!(read("short", 1_000).await, short);
    let (some, more) = (read("long", 2_000).await, read("long", 4_000).await);
    assert_eq!(more - some, 2 * long);
    let (some, more) = (read("chain", 2_000).await, read("chain", 4_000).await);
    assert_eq!(more - some, 2 * (short + long));

    // A block checks and keeps what it writes into a document too. If that is too much, it writes
    // nothing.
    let of_all = |sent: u64, written: u64| {
        let checked = ((sent + written) * 152).div_ceil(1_000) * u64::from(costs.pattern_steps);
        checked + written.div_ceil(1_024) * u64::from(costs.kilobyte)
    };
    let none = read("written", 0).await;
    let more = async |length: usize| read("written", length).await - none;
    assert_eq!(more(1_000).await, of_all(1_000, 16_000));
    assert_eq!(more(4_095).await, of_all(4_095, 16 * 4_095));
    assert_eq!(more(4_096).await, of_all(4_096, 0));

    // A moderator who changes one field makes the block check all strings that the document has.
    let change = |name: &str| {
        let action = ContractUserModerationAction::ChangeDocumentFields {
            document_type_name: name.to_string(),
            document_id: Identifier::from([7; 32]),
            fields: BTreeMap::from([("free".to_string(), Value::Text("a".to_string()))]),
            reason: Default::default(),
        };
        let change = ContractUserModerationTransitionV0 {
            data_contract_id: contract.id(),
            action,
            ..Default::default()
        };
        let change = StateTransition::from(ContractUserModerationTransition::V0(change));
        run_cost(&p, &change.serialize_to_bytes().unwrap()).read
    };
    // Two of 5,000 characters and three of ten, each of which may take four bytes.
    let steps = (40_120 * 152_u64).div_ceil(1_000) + (100 * 152_u64).div_ceil(1_000);
    let checked = change("short") - change("none");
    assert_eq!(checked, steps * u64::from(costs.pattern_steps));
}

/// A type can ask for so many index levels and for such patterns that a document takes too long which
/// has long strings and names many large contracts. Whoever sends one is told so before anybody pays,
/// and can still do all else with the document.
#[tokio::test]
async fn should_leave_ways_out_for_a_document_that_takes_too_long_with_long_strings() {
    let version = PlatformVersion::latest();
    let mut p = platform_with_lock();
    let who = sender(&mut p, 45, dash_to_credits!(500.0));
    let contract_of = |id: u8, mut content: serde_json::Value| {
        content["$formatVersion"] = "1".into();
        content["id"] = json!(Identifier::from([id; 32]));
        content["ownerId"] = json!(who.identity.id());
        content["version"] = 1.into();
        DataContract::from_json(content, true, version).unwrap()
    };
    let insert = |contract: &DataContract| {
        p.drive
            .insert_contract(contract, BlockInfo::default(), true, None, version)
            .unwrap();
    };
    let word = |position: u8, size: u16| json!({ "type": "string", "minLength": 1, "maxLength": size, "position": position });
    let named: Vec<_> = (100..=255)
        .map(|number| {
            insert(&contract_of(number, many_types()));
            Identifier::from([number; 32])
        })
        .collect();
    let contracts = json!({
        "type": "array", "maxItems": named.len(), "position": 0,
        "items": {
            "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
            "contentMediaType": "application/x.dash.dpp.identifier",
            "refersTo": { "type": "contract" },
        },
    });
    let mut properties = serde_json::Map::from_iter([("contracts".to_string(), contracts)]);
    for number in 0..9 {
        properties.insert(format!("word{number}"), word(1 + number, 32));
    }
    for number in 0..11 {
        let mut text = word(10 + number, 5_100);
        text["pattern"] = "^([a-z]{1700})*$".into();
        properties.insert(format!("text{number}"), text);
    }
    // 240 entries of ten levels each. No two of them share one, as their windows start at other times.
    let index = |number: usize| {
        let place = |word: usize| match number {
            9 => 8 - word,
            _ => (word + number) % 9,
        };
        let words = (0..9).map(|word| json!({ format!("word{}", place(word)): "asc" }));
        let first = [json!({ "$createdAt": "asc" })];
        let places: Vec<_> = first.into_iter().chain(words).collect();
        json!({
            "name": format!("index{number}"),
            "timeRange": { "on": "$createdAt", "range": 480, "step": 20, "phase": number, "ttl": 480 },
            "properties": places,
        })
    };
    let words = (0..9).map(|number| format!("word{number}"));
    let required: Vec<_> = ["$createdAt".to_string()]
        .into_iter()
        .chain(words)
        .collect();
    let contract = contract_of(
        1,
        json!({ "documentSchemas": { "dear": {
            "type": "object", "documentsMutable": true, "canBeDeleted": true,
            "transferable": 1, "tradeMode": 1,
            "properties": properties,
            "indices": (0..10).map(index).collect::<Vec<_>>(),
            "required": required,
            "additionalProperties": false,
        } } }),
    );
    insert(&contract);
    let document_type = contract.document_type_for_name("dear").unwrap();
    let document = |texts: usize, names: usize| {
        let word = |word: String| Value::Text(word);
        let named = named.iter().take(names);
        let named = named.map(|id| Value::Identifier(id.to_buffer()));
        let named = [("contracts".to_string(), Value::Array(named.collect()))];
        let words = (0..9).map(|number| (format!("word{number}"), word("a".to_string())));
        let texts = (0..texts).map(|number| (format!("text{number}"), word("a".repeat(5_100))));
        Document::from(DocumentV0 {
            id: Identifier::from([7; 32]),
            owner_id: who.identity.id(),
            properties: named.into_iter().chain(words).chain(texts).collect(),
            revision: Some(2),
            created_at: Some(1_000_000_000),
            ..Default::default()
        })
    };
    let mut stored = document(0, named.len());
    stored.set_revision(Some(1));
    let stored = DocumentAndContractInfo {
        owned_document_info: OwnedDocumentInfo {
            document_info: DocumentInfo::DocumentRefInfo((&stored, None)),
            owner_id: Some(who.identity.id().to_buffer()),
        },
        contract: &contract,
        document_type,
    };
    p.drive
        .add_document_for_contract(stored, false, BlockInfo::default(), true, None, version)
        .unwrap();

    let costs = version.consensus.ordering.unwrap().costs;
    let bytes = |one: StateTransition| one.serialize_to_bytes().unwrap();
    let (key, signer) = (&who.critical_key, &who.signer);
    let replace = async |texts, names| {
        let new = document(texts, names);
        let replace = BatchTransition::new_document_replacement_transition_from_document(
            new,
            document_type,
            key,
            1,
            0,
            None,
            signer,
            version,
            None,
        );
        bytes(replace.await.unwrap())
    };
    let too_long = replace(11, named.len()).await;
    let own = run_cost(&p, &too_long);
    let most = own.in_its_own_block();
    assert!(most > costs.longest.into(), "{own:?}");
    // What it counts and what it may, in the error.
    let said = StateTransitionTakesTooLongError::new(most, costs.longest.into());
    let said = ConsensusError::from(said);
    let info = said.response_info_with_item_index(None, version).unwrap();
    assert_eq!(refusal(&p, &too_long), (said.code(), info));

    let one = document(0, named.len());
    let transfer = BatchTransition::new_document_transfer_transition_from_document(
        one.clone(),
        document_type,
        Identifier::from([9; 32]),
        key,
        1,
        0,
        None,
        signer,
        version,
        None,
    );
    let price = BatchTransition::new_document_update_price_transition_from_document(
        one.clone(),
        document_type,
        1,
        key,
        1,
        0,
        None,
        signer,
        version,
        None,
    );
    let purchase = BatchTransition::new_document_purchase_transition_from_document(
        one.clone(),
        document_type,
        who.identity.id(),
        1,
        key,
        1,
        0,
        None,
        signer,
        version,
        None,
    );
    let delete = BatchTransition::new_document_deletion_transition_from_document(
        one,
        document_type,
        key,
        1,
        0,
        None,
        signer,
        version,
        None,
    );
    let moderation = ContractUserModerationTransitionV0 {
        data_contract_id: contract.id(),
        action: ContractUserModerationAction::DeleteDocument {
            document_type_name: "dear".to_string(),
            document_id: Identifier::from([7; 32]),
            reason: Default::default(),
        },
        ..Default::default()
    };
    let moderation = ContractUserModerationTransition::V0(moderation);
    let ways_out = [
        ("fewer names", replace(5, 20).await),
        ("no strings", replace(0, 60).await),
        ("transfer", bytes(transfer.await.unwrap())),
        ("price", bytes(price.await.unwrap())),
        ("purchase", bytes(purchase.await.unwrap())),
        ("delete", bytes(delete.await.unwrap())),
        ("delete by a moderator", bytes(moderation.into())),
    ];
    for (what, transaction) in ways_out {
        let own = run_cost(&p, &transaction);
        assert!(
            own.in_its_own_block() <= costs.longest.into(),
            "{what}: {own:?}"
        );
    }
}

/// The last approval moves those of all others.
#[tokio::test]
async fn should_count_the_members_of_a_group_for_an_approval() {
    let version = PlatformVersion::latest();
    let mut p = platform_with_lock();
    let who = sender(&mut p, 45, dash_to_credits!(5.0));
    let group = |count: u8| {
        let members = (0..count).map(|member| (Identifier::from([member; 32]), 1));
        Group::V0(GroupV0 {
            members: members.collect(),
            required_power: 2,
        })
    };
    let (contract, token) = create_token_contract_with_owner_identity(
        &mut p,
        who.identity.id(),
        None::<fn(&mut TokenConfiguration)>,
        None,
        Some([(0, group(2)), (1, group(200))].into()),
        None,
        version,
    );
    let read = async |group_contract_position, action_is_proposer| {
        let info = GroupStateTransitionInfo {
            group_contract_position,
            action_id: Identifier::from([1; 32]),
            action_is_proposer,
        };
        let status = match action_is_proposer {
            true => GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(
                group_contract_position,
            ),
            false => GroupStateTransitionInfoStatus::GroupStateTransitionInfoOtherSigner(info),
        };
        let mint = BatchTransition::new_token_mint_transition(
            token,
            who.identity.id(),
            contract.id(),
            0,
            1,
            None,
            None,
            Some(status),
            &who.critical_key,
            1,
            0,
            &who.signer,
            version,
            None,
        );
        run_cost(&p, &mint.await.unwrap().serialize_to_bytes().unwrap()).read
    };
    let costs = version.consensus.ordering.unwrap().costs;
    assert_eq!(read(1, true).await, 0);
    assert_eq!(read(0, false).await, 0);
    let all = 200 * u64::from(costs.group_member);
    assert!(read(1, false).await + u64::from(costs.batch_member) >= all);
}

/// A platform whose Dash Core knows a chain lock.
fn platform_with_lock() -> Platform {
    let mut p = platform();
    p.core_rpc
        .expect_get_best_chain_lock()
        .returning(|| Ok(chain_lock(2)));
    p
}

async fn payments_of(from: &Sender, to: Identifier, nonces: Range<IdentityNonce>) -> Vec<Vec<u8>> {
    let mut payments = Vec::new();
    for nonce in nonces {
        payments.push(payment(from, to, 1_000_000, nonce).await.transaction);
    }
    payments
}

async fn new_contract(owner: &Sender) -> Vec<u8> {
    let mut contract = many_types();
    contract["$formatVersion"] = "1".into();
    contract["id"] = json!(Identifier::from([1; 32]));
    contract["ownerId"] = json!(owner.identity.id());
    contract["version"] = 1.into();
    let identity = owner.identity.clone().into_partial_identity_info();
    let create = DataContractCreateTransition::new_from_data_contract(
        DataContract::from_json(contract, false, VERSION).unwrap(),
        1,
        &identity,
        owner.critical_key.id(),
        &owner.signer,
        VERSION,
        None,
    );
    create.await.unwrap().serialize_to_bytes().unwrap()
}

#[tokio::test]
async fn should_put_last_what_it_never_checked() {
    let (p, [unknown, _, other]) = two_who_pay().await;
    assert_eq!(first_of(&p, &[&unknown, &other], &[], &[]), 1);
    assert_eq!(first_of(&p, &[&unknown], &[], &[]), 0);
}

#[tokio::test]
async fn should_give_little_room_to_all_together_who_were_left_out() {
    let mut p = platform();
    let to = sender(&mut p, 60, dash_to_credits!(1.0)).identity.id();
    p.core_rpc
        .expect_get_best_chain_lock()
        .returning(|| Ok(chain_lock(2)));
    let (mut offered, mut left_out) = (Vec::new(), Vec::new());
    for seed in [100, 110, 120, 130, 140, 150] {
        let rich = sender(&mut p, seed, dash_to_credits!(5.0));
        for nonce in 1..=8 {
            offered.push(payment(&rich, to, 1_000_000, nonce).await.transaction);
        }
        left_out.push(payment(&rich, to, 1_000_000, 9).await.transaction);
    }
    let taken = |left_out: &[Vec<u8>]| {
        let picks = picks(&p, &offered, &[], left_out).into_iter();
        picks.filter(|is_taken| *is_taken).count()
    };
    assert_eq!(taken(&[]), offered.len());
    let few = taken(&left_out);
    assert!((1..offered.len() * 2 / 3).contains(&few), "{few}");
}

#[tokio::test]
async fn should_wait_with_a_transition_that_was_left_out_twice() {
    let mut p = platform();
    let owner = sender(&mut p, 45, dash_to_credits!(1.0));
    let to = sender(&mut p, 60, dash_to_credits!(1.0)).identity.id();
    p.core_rpc
        .expect_get_best_chain_lock()
        .returning(|| Ok(chain_lock(2)));
    let raw = bytes(vec![payment(&owner, to, 100_000, 1).await]);
    assert_eq!(picks(&p, &raw, &[], &raw), [true]);
    let twice = [raw[0].clone(), raw[0].clone()];
    assert_eq!(picks(&p, &raw, &[], &twice), [false]);
}

/// Each of these passes `check_tx`, and there are not enough credits for all.
#[tokio::test]
async fn should_order_no_more_of_a_signer_than_it_can_pay_for() {
    let mut p = platform();
    p.core_rpc
        .expect_get_best_chain_lock()
        .returning(|| Ok(chain_lock(2)));
    let to = sender(&mut p, 60, dash_to_credits!(1.0)).identity.id();
    let rich = sender(&mut p, 75, dash_to_credits!(1.0));
    let one = payment(&rich, to, 100_000, 1).await.transaction;
    let asked = asked(&p, &one);
    let owner = sender(&mut p, 45, asked * 5 / 2);
    let mut raw = Vec::new();
    for nonce in 1..=5 {
        raw.push(payment(&owner, to, 100_000, nonce).await);
    }
    let raw = bytes(raw);
    let taken = |open: usize| {
        let picks = picks(&p, &raw[open..], &raw[..open], &[]).into_iter();
        picks.filter(|is_taken| *is_taken).count()
    };
    assert_eq!([0, 1, 2].map(taken), [2, 1, 0]);
    assert_eq!(order_and_run(&p, &raw, 0), (2, 0));
}

/// A vote on a poll by a masternode.
fn vote(voter: u8, nonce: IdentityNonce, poll: &VotePoll) -> Vec<u8> {
    let vote = ResourceVoteV0 {
        vote_poll: poll.clone(),
        resource_vote_choice: ResourceVoteChoice::Abstain,
    };
    let vote = MasternodeVoteTransition::V0(MasternodeVoteTransitionV0 {
        pro_tx_hash: Identifier::from([voter; 32]),
        voter_identity_id: Identifier::from([voter + 100; 32]),
        vote: Vote::ResourceVote(ResourceVote::V0(vote)),
        nonce,
        signature_public_key_id: 0,
        signature: vec![1; 65].into(),
    });
    let vote: StateTransition = vote.into();
    vote.serialize_to_bytes().unwrap()
}

#[test]
fn should_take_the_votes_of_others_when_those_of_one_voter_were_left_out() {
    let mut p = platform();
    p.core_rpc
        .expect_get_best_chain_lock()
        .returning(|| Ok(chain_lock(2)));
    let poll = VotePoll::ContestedDocumentResourceVotePoll(ContestedDocumentResourceVotePoll {
        contract_id: Identifier::from([9; 32]),
        document_type_name: "domain".to_string(),
        index_name: "parentNameAndLabel".to_string(),
        index_values: vec!["dash".into(), "name".into()],
    });
    let version = PlatformVersion::latest();
    let mut other_poll = poll.clone();
    let VotePoll::ContestedDocumentResourceVotePoll(other) = &mut other_poll else {
        panic!("a contest");
    };
    other.index_values = vec!["dash".into(), "other".into()];
    let id = poll.unique_id(version).unwrap();
    let paid = p
        .drive
        .add_prefunded_specialized_balance(id, dash_to_credits!(1.0), None, version);
    paid.unwrap();
    let left_out: Vec<_> = (1..6).map(|nonce| vote(1, nonce, &poll)).collect();
    let offered = [vote(2, 1, &poll), vote(3, 1, &poll), vote(3, 2, &poll)];
    let picks = picks(&p, &offered, &[], &left_out);
    assert_eq!(picks, [true, true, false]);

    // The credits for the poll may be gone after an open vote whose cost this node does not know.
    let next = vote(4, 1, &poll);
    let event = ExecutionEvent::PaidFixedCost {
        operations: Vec::new(),
        fees_to_add_to_pool: 1,
    };
    let transition = decoded(&next);
    let bill = Bill::new(
        &p.drive,
        &transition,
        &event,
        &FeeResult::default(),
        0,
        version,
    );
    let bill = Some(bill.unwrap());
    assert_eq!(standing_of(&p, &next, bill), Standing::Funded);
    let poor = Few {
        count: 1,
        is_late: false,
    };
    let sure = vote(5, 1, &other_poll);
    assert_eq!(
        standing_of(&p, &sure, Some(Bill::default())),
        Standing::Funded
    );
    let open: &[&[u8]] = &[&vote(6, 1, &poll)];
    let earlier = EarlierOrders {
        open,
        left_out: &[],
    };
    assert_eq!(choose(&p, poor, &[&next, &sure], earlier), [1]);
}

/// A block bills the read of a contract that a key is bound to, by the size that it has then.
#[tokio::test]
async fn should_wait_with_a_key_that_is_bound_to_a_contract_that_changes() {
    let mut p = platform();
    p.core_rpc
        .expect_get_best_chain_lock()
        .returning(|| Ok(chain_lock(2)));
    let owner = sender(&mut p, 45, dash_to_credits!(10.0));
    let mut user = sender(&mut p, 60, dash_to_credits!(1.0));
    let schemas = json!({
        "note": {
            "type": "object",
            "properties": { "text": { "type": "string", "maxLength": 50, "position": 0 } },
            "additionalProperties": false,
        }
    });
    let mut contract = DataContract::from_json(
        json!({
            "$formatVersion": "1",
            "id": Identifier::from([7; 32]),
            "ownerId": owner.identity.id(),
            "version": 1,
            "documentSchemas": schemas,
        }),
        false,
        VERSION,
    )
    .unwrap();
    p.drive
        .insert_contract(&contract, BlockInfo::default(), true, None, VERSION)
        .unwrap();
    contract.increment_version();
    let identity = owner.identity.clone().into_partial_identity_info();
    let update = DataContractUpdateTransition::new_from_data_contract(
        contract,
        &identity,
        owner.critical_key.id(),
        1,
        0,
        &owner.signer,
        VERSION,
        None,
    );
    let update = [update.await.unwrap().serialize_to_bytes().unwrap()];
    let mut key = user.critical_key.clone();
    key.set_id(3);
    key.set_purpose(Purpose::ENCRYPTION);
    key.set_security_level(SecurityLevel::MEDIUM);
    let mut random = StdRng::seed_from_u64(5);
    let data = KeyType::ML_KEM_768.random_public_key_data(&mut random, VERSION);
    key.set_key_type(KeyType::ML_KEM_768);
    key.set_data(data.unwrap().into());
    let bounds = ContractBounds::SingleContract {
        id: Identifier::from([7; 32]),
    };
    let IdentityPublicKey::V0(inner) = &mut key else {
        panic!("a key of the first version");
    };
    inner.contract_bounds = Some(bounds);
    let bound = [addition(&mut user, key).await];
    assert_eq!(picks(&p, &bound, &[], &[]), [true]);
    assert_eq!(picks(&p, &bound, &update, &[]), [false]);
    let costs = PlatformVersion::latest().consensus.ordering.unwrap().costs;
    let loaded = u64::from(costs.contract_loaded) + loads_of(&p, 7);
    assert_eq!(run_cost(&p, &bound[0]).read, loaded);
}

#[test]
fn should_put_only_a_newer_chain_lock_into_an_order() {
    let mut p = platform();
    p.core_rpc
        .expect_get_best_chain_lock()
        .returning(|| Ok(chain_lock(7)));
    let lock = |core_height| {
        let pick = pick(&p, core_height, &[], EarlierOrders::default());
        pick.chain_lock.map(|lock| lock.block_height)
    };
    assert_eq!(lock(6), Some(7));
    assert_eq!(lock(7), None);
}

/// The registration of a contract with a nonce of its owner.
async fn registration(owner: &Sender, nonce: IdentityNonce) -> RawStateTransition {
    let version = PlatformVersion::latest();
    let id = owner.identity.id();
    let contract = get_dashpay_contract_fixture(Some(id), nonce, version.protocol_version);
    let identity = owner.identity.clone().into_partial_identity_info();
    let registration = DataContractCreateTransition::new_from_data_contract(
        contract.data_contract_owned(),
        nonce,
        &identity,
        owner.critical_key.id(),
        &owner.signer,
        version,
        None,
    );
    legacy(registration.await.unwrap())
}

#[tokio::test]
async fn should_order_a_nonce_once_whatever_uses_it() {
    let mut p = platform();
    let owner = sender(&mut p, 45, dash_to_credits!(20.0));
    let to = sender(&mut p, 60, dash_to_credits!(1.0)).identity.id();
    p.core_rpc
        .expect_get_best_chain_lock()
        .returning(|| Ok(chain_lock(2)));
    let mut raw = Vec::new();
    for nonce in 1..=2 {
        raw.push(payment(&owner, to, 100_000, nonce).await);
    }
    for nonce in 1..=3 {
        raw.push(registration(&owner, nonce).await);
    }
    let raw = bytes(raw);
    assert_eq!(picks(&p, &raw, &[], &[]), [true, true, false, false, true]);
    assert_eq!(picks(&p, &raw[2..], &raw[..2], &[]), [false, false, true]);
}

#[tokio::test]
async fn should_order_no_nonce_that_is_too_far_below_an_open_one() {
    let mut p = platform();
    let owner = sender(&mut p, 45, dash_to_credits!(20.0));
    let to = sender(&mut p, 60, dash_to_credits!(1.0)).identity.id();
    p.core_rpc
        .expect_get_best_chain_lock()
        .returning(|| Ok(chain_lock(2)));
    let mut raw = Vec::new();
    for nonce in [48, 23, 24, 25, 47] {
        raw.push(payment(&owner, to, 100_000, nonce).await);
    }
    let raw = bytes(raw);
    assert_eq!(picks(&p, &raw, &[], &[]), [true, false, false, true, true]);
    let open = &raw[..1];
    assert_eq!(picks(&p, &raw[1..], open, &[]), [false, false, true, true]);
    // The other way round each of them can run.
    let mut upwards = raw.clone();
    upwards.rotate_left(1);
    assert_eq!(picks(&p, &upwards, &[], &[]), [true; 5]);
}

/// Funds an address with locked coins and with some that another address has.
fn funding(lock: u8, nonce: u32) -> Vec<u8> {
    let transition = AddressFundingFromAssetLockTransitionV0 {
        asset_lock_proof: AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 1,
            out_point: OutPoint {
                txid: Txid::from_byte_array([lock; 32]),
                vout: 0,
            },
        }),
        inputs: [(PlatformAddress::P2pkh([7; 20]), (nonce, 1_000_000_000))].into(),
        outputs: [(PlatformAddress::P2pqkh([lock; 32]), None)].into(),
        fee_strategy: vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
        user_fee_increase: 0,
        signature: vec![1; 65].into(),
        input_witnesses: vec![AddressWitness::P2pkh {
            signature: vec![1; 65].into(),
        }],
    };
    let transition = AddressFundingFromAssetLockTransition::V0(transition);
    let transition: StateTransition = transition.into();
    transition.serialize_to_bytes().unwrap()
}

#[test]
fn should_order_the_nonce_of_an_address_once_whatever_else_pays() {
    let mut p = platform();
    p.core_rpc
        .expect_get_best_chain_lock()
        .returning(|| Ok(chain_lock(2)));
    let raw = [funding(1, 1), funding(2, 1), funding(3, 2)];
    assert_eq!(picks(&p, &raw, &[], &[]), [true, false, true]);
    assert_eq!(picks(&p, &raw[1..], &raw[..1], &[]), [false, true]);
}

/// The update that adds a key to an identity.
async fn addition(who: &mut Sender, key: IdentityPublicKey) -> Vec<u8> {
    who.identity.set_revision(1);
    let version = PlatformVersion::latest();
    let update = IdentityUpdateTransition::try_from_identity_with_signer(
        &who.identity,
        &0,
        vec![key],
        vec![],
        1,
        0,
        &who.signer,
        version,
        None,
    );
    update.await.unwrap().serialize_to_bytes().unwrap()
}

#[tokio::test]
async fn should_order_a_key_twice_that_a_stranger_can_register_too() {
    let mut p = platform();
    let version = PlatformVersion::latest();
    let mut owner = sender(&mut p, 45, dash_to_credits!(1.0));
    let mut stranger = sender(&mut p, 60, dash_to_credits!(1.0));
    p.core_rpc
        .expect_get_best_chain_lock()
        .returning(|| Ok(chain_lock(2)));
    let mut random = StdRng::seed_from_u64(5);
    let data = KeyType::ML_KEM_768.random_public_key_data(&mut random, version);
    let mut key = owner.critical_key.clone();
    key.set_id(3);
    key.set_purpose(Purpose::ENCRYPTION);
    key.set_security_level(SecurityLevel::MEDIUM);
    key.set_key_type(KeyType::ML_KEM_768);
    key.set_data(data.unwrap().into());
    let updates = [
        addition(&mut stranger, key.clone()).await,
        addition(&mut owner, key).await,
    ];
    assert_eq!(order_and_run(&p, &updates, 0), (2, 0));
    assert_eq!(picks(&p, &updates[1..], &updates[..1], &[]), [true]);
}

#[tokio::test]
async fn should_not_let_payments_pass_to_an_identity_that_does_not_exist() {
    let mut p = platform();
    let owner = sender(&mut p, 45, dash_to_credits!(1.0));
    let friend = sender(&mut p, 60, dash_to_credits!(1.0)).identity.id();
    let nobody = Identifier::from([77; 32]);
    for (to, is_good) in [(friend, true), (nobody, false)] {
        let payment = payment(&owner, to, 1_000_000, 1).await.transaction;
        for is_again in [false, true] {
            let (code, _) = check_transaction(&p, &payment, is_again);
            assert_eq!(code == 0, is_good, "{is_again}");
        }
    }
}

/// Has something else use a lock before, so that only so much of it is left.
fn use_lock(p: &Platform, proof: &AssetLockProof, left: Credits) {
    let AssetLockProof::Instant(instant) = proof else {
        panic!("an instant lock");
    };
    let output = instant.output().unwrap();
    let value = AssetLockValue::new(
        output.value * 1000,
        output.script_pubkey.0.clone(),
        left,
        vec![],
        VERSION,
    );
    let used = SystemOperationType::AddUsedAssetLock {
        asset_lock_outpoint: Bytes36::new(proof.out_point().unwrap().into()),
        asset_lock_value: value.unwrap(),
    };
    let used = vec![DriveOperation::SystemOperation(used)];
    p.drive
        .apply_drive_operations(used, true, &BlockInfo::default(), None, VERSION)
        .unwrap();
}

/// The identity pays what the locked coins do not cover, and has credits for one.
#[tokio::test]
async fn should_order_few_top_ups_that_the_locked_coins_do_not_pay_for() {
    enum Most {
        AnOrder,
        /// More of one signer do not fit into its share of an order.
        AShare,
        One,
    }
    let used = Some(51_000_000);
    for (increase, left, most) in [
        (0, None, Most::AnOrder),
        // The coins are enough, but not twice.
        (800, None, Most::AShare),
        (800, used, Most::AShare),
        (10_000, None, Most::One),
    ] {
        let mut p = platform();
        p.core_rpc
            .expect_get_best_chain_lock()
            .returning(|| Ok(chain_lock(2)));
        let owner = sender(&mut p, 45, 700_000_000).identity;
        let version = PlatformVersion::latest();
        let mut random = StdRng::seed_from_u64(99);
        let mut offered = Vec::new();
        for _ in 0..60 {
            let key =
                KeyType::ECDSA_SECP256K1.random_public_and_private_key_data(&mut random, version);
            let (_, secret) = key.unwrap();
            let key = PrivateKey::from_byte_array(&secret, Network::Testnet).unwrap();
            let proof = instant_asset_lock_proof_fixture(Some(key), Some(100_000));
            if let Some(left) = left {
                use_lock(&p, &proof, left);
            }
            let top_up = IdentityTopUpTransition::try_from_identity_with_private_key(
                &owner,
                proof,
                secret.as_slice(),
                increase,
                version,
                None,
            );
            offered.push(top_up.unwrap().serialize_to_bytes().unwrap());
        }
        // A check of what waits works out no fee, so what the first one found stays.
        for is_again in [false, true] {
            let priority = check_transaction(&p, &offered[0], is_again).1;
            assert_eq!(priority < 0, increase > 0, "{increase} {left:?} {is_again}");
        }
        let limit = u64::from(
            PlatformVersion::latest()
                .consensus
                .ordering
                .unwrap()
                .costs
                .limit,
        );
        let own = run_cost(&p, &offered[0]).with_later_blocks();
        let most = match most {
            Most::AnOrder => limit / own,
            Most::AShare => limit / 8 / own,
            Most::One => 1,
        };
        assert!(most < offered.len() as u64);
        let ran = order_and_run(&p, &offered, 0);
        assert_eq!(ran, (most as usize, 0), "{increase} {left:?}");
    }
}

/// Whatever is left over only has to pay for what a block may ask beyond the fee.
#[tokio::test]
async fn should_order_a_payment_of_nearly_everything_before_doubtful_ones() {
    let mut p = platform();
    p.core_rpc
        .expect_get_best_chain_lock()
        .returning(|| Ok(chain_lock(2)));
    let to = sender(&mut p, 60, dash_to_credits!(1.0)).identity.id();
    let owner = sender(&mut p, 45, dash_to_credits!(100.0));
    let amount = dash_to_credits!(100.0) - 40_000_000;
    let raw = bytes(vec![payment(&owner, to, amount, 1).await]);
    assert_eq!(standing(&p, &raw[0]), Standing::Funded);
    assert_eq!(order_and_run(&p, &raw, 0), (1, 0));
}

/// Somebody with little more than the fee is not refused. It waits behind those who have plenty, and
/// on a quiet chain nobody else is there.
#[tokio::test]
async fn should_put_a_payment_last_that_takes_nearly_everything() {
    let mut p = platform();
    p.core_rpc
        .expect_get_best_chain_lock()
        .returning(|| Ok(chain_lock(2)));
    let to = sender(&mut p, 60, dash_to_credits!(1.0)).identity.id();
    let amount = dash_to_credits!(1.0);
    let rich = sender(&mut p, 75, 2 * amount);
    let one = payment(&rich, to, amount, 1).await.transaction;
    let (cost, asked) = (cost(&p, &one), asked(&p, &one));
    let a_tenth_more = asked + (asked - amount) / 10;
    let balances = [
        (45, cost, 0),
        (90, cost - 1, i64::MIN),
        (105, a_tenth_more, i64::MIN),
        (120, asked, i64::MIN),
    ];
    for (seed, balance, priority) in balances {
        let owner = sender(&mut p, seed, balance);
        let payment = payment(&owner, to, amount, 1).await.transaction;
        for is_again in [false, true] {
            assert_eq!(check_transaction(&p, &payment, is_again), (0, priority));
        }
        let is_first = first_of(&p, &[&payment, &one], &[], &[]) == 0;
        assert_eq!(is_first, priority == 0);
        assert_eq!(order_and_run(&p, &[payment], 0), (1, 0));
    }
}

/// A withdrawal asks for more than it takes. The second one has to find that too.
#[tokio::test]
async fn should_order_no_more_withdrawals_than_a_block_takes() {
    let amount = dash_to_credits!(0.1);
    let balances = [
        (amount + 395_000_000, 0),
        (amount + 405_000_000, 1),
        (2 * amount + 520_000_000, 1),
        (2 * amount + 1_000_000_000, 2),
    ];
    for (balance, count) in balances {
        let mut p = platform();
        p.core_rpc
            .expect_get_best_chain_lock()
            .returning(|| Ok(chain_lock(2)));
        let owner = sender(&mut p, 45, balance);
        let (id, key) = (owner.identity.id(), &owner.transfer_key);
        let mut raw = Vec::new();
        for nonce in 1..=2 {
            raw.push(legacy(withdrawal(id, nonce, &owner.signer, key).await).transaction);
        }
        let taken: Vec<_> = raw
            .iter()
            .filter(|one| check_transaction(&p, one, false).0 == 0)
            .map(Vec::as_slice)
            .collect();
        let room = Few {
            count: 9,
            is_late: false,
        };
        let taken = choose(&p, room, &taken, EarlierOrders::default());
        assert_eq!(taken.len() as u64, count, "{balance}");
    }
}

/// Some 60 kilobytes, as contracts were stored before protocol version 16.
fn many_types() -> serde_json::Value {
    let schemas: serde_json::Map<_, _> = (0..40)
        .map(|index| {
            let properties = strings(20, Some("what this is for"));
            (format!("type{index}"), object(properties))
        })
        .collect();
    json!({ "documentSchemas": schemas })
}

/// Nearly the most that a contract may take which was stored compiled, from few bytes.
fn one_definition_in_many_places(types: usize) -> serde_json::Value {
    let schemas: serde_json::Map<_, _> = (0..types)
        .map(|index| {
            let places: serde_json::Map<_, _> = (0..12)
                .map(|position| {
                    let place = json!({"$ref": "#/$defs/shared", "position": position});
                    (format!("place{position}"), place)
                })
                .collect();
            (format!("type{index}"), object(places))
        })
        .collect();
    json!({
        "schemaDefs": {
            "shared": {
                "type": "object",
                "properties": strings(160, None),
                "additionalProperties": false,
            },
        },
        "documentSchemas": schemas,
    })
}

fn strings(count: u32, description: Option<&str>) -> serde_json::Map<String, serde_json::Value> {
    let one = |position: u32| {
        let mut property = json!({"type": "string", "maxLength": 50, "position": position});
        if let Some(description) = description {
            property["description"] = description.into();
        }
        (format!("property{position}"), property)
    };
    (0..count).map(one).collect()
}

fn object(properties: serde_json::Map<String, serde_json::Value>) -> serde_json::Value {
    json!({
        "type": "object",
        "canBeDeleted": true,
        "properties": properties,
        "additionalProperties": false,
    })
}

/// A block bills every contract that a new one refers to by its size, which `check_tx` never sees.
#[tokio::test]
async fn should_order_first_only_a_contract_whose_signer_can_pay_for_all_it_refers_to() {
    let mut p = platform();
    p.core_rpc
        .expect_get_best_chain_lock()
        .returning(|| Ok(chain_lock(2)));
    let author = sender(&mut p, 45, dash_to_credits!(10.0));
    let contract = |id: u8, owner: &Identity, mut content: serde_json::Value| {
        content["config"] = json!({ "$formatVersion": "2", "keepsHistory": id >= 200 });
        content["$formatVersion"] = "1".into();
        content["id"] = json!(Identifier::from([id; 32]));
        content["ownerId"] = json!(owner.id());
        content["version"] = 1.into();
        DataContract::from_json(content, false, VERSION).unwrap()
    };
    let cases = [
        (100, 5, many_types(), 1_000_000),
        // More of these would take so long that it has to be sure who pays.
        (200, 1, one_definition_in_many_places(2), 12_000_000),
    ];
    for (first, count, content, least) in cases {
        let mut references = serde_json::Map::new();
        for number in 0..count {
            let large = contract(first + number, &author.identity, content.clone());
            p.drive
                .insert_contract(&large, BlockInfo::default(), true, None, VERSION)
                .unwrap();
            let (fee, _) = p
                .drive
                .get_contract_with_fetch_info_and_fee(
                    large.id().to_buffer(),
                    Some(&Default::default()),
                    false,
                    None,
                    VERSION,
                )
                .unwrap();
            let fee = fee.unwrap().total_base_fee();
            let most = cost_of_a_contract(&p.drive, &Default::default(), VERSION).unwrap();
            assert!((least..most).contains(&fee), "{fee}");
            let reference = json!({
                "type": "array",
                "byteArray": true,
                "minItems": 32,
                "maxItems": 32,
                "contentMediaType": "application/x.dash.dpp.identifier",
                "position": number,
                "refersTo": {
                    "type": "deletableDocument",
                    "contractId": large.id(),
                    "documentType": "type0",
                },
            });
            references.insert(format!("reference{number}"), reference);
        }
        let note = json!({
            "type": "object",
            "properties": references,
            "additionalProperties": false,
        });
        let content = json!({ "documentSchemas": { "note": note } });
        let create = async |who: &Sender| {
            let identity = who.identity.clone().into_partial_identity_info();
            let create = DataContractCreateTransition::new_from_data_contract(
                contract(1, &who.identity, content.clone()),
                1,
                &identity,
                who.critical_key.id(),
                &who.signer,
                VERSION,
                None,
            );
            create.await.unwrap().serialize_to_bytes().unwrap()
        };
        let one = create(&author).await;
        let (asked, cost) = (asked(&p, &one), cost(&p, &one));
        let cases = [(first + 25, asked, i64::MIN, 1), (first + 40, cost, 0, 0)];
        for (seed, balance, priority, unpaid) in cases {
            let who = sender(&mut p, seed.into(), balance);
            let one = create(&who).await;
            assert_eq!(check_transaction(&p, &one, false), (0, priority));
            assert_eq!(order_and_run(&p, &[one], 0), (1, unpaid), "{priority}");
        }
    }
}

/// A contract with one type that has ten indexes. The documents of it have so many entries in nine of
/// them.
fn indexed(p: &Platform, id: u8, entries: u16) -> DataContract {
    let word = json!({ "type": "string", "minLength": 1, "maxLength": 32 });
    let words = (0..9).map(|position| {
        let mut word = word.clone();
        word["position"] = position.into();
        (format!("word{position}"), word)
    });
    let mut properties: serde_json::Map<_, _> = words.collect();
    let required: Vec<_> = properties.keys().cloned().collect();
    let tags = json!({ "type": "array", "items": word, "maxItems": entries, "position": 9 });
    properties.insert("tags".to_string(), tags);
    let index = |number: usize| {
        let words = (0..=number % 9).map(|word| format!("word{word}"));
        let first = (number > 0).then(|| "tags".to_string());
        let names = first.into_iter().chain(words);
        let names: Vec<_> = names.map(|name| json!({ name: "asc" })).collect();
        json!({ "name": format!("index{number}"), "properties": names })
    };
    let content = json!({
        "$formatVersion": "1",
        "id": Identifier::from([id; 32]),
        "ownerId": Identifier::from([id; 32]),
        "version": 1,
        "documentSchemas": { "note": {
            "type": "object",
            "properties": properties,
            "indices": (0..10).map(index).collect::<Vec<_>>(),
            "required": required,
            "additionalProperties": false,
        } },
    });
    let contract = DataContract::from_json(content, true, VERSION).unwrap();
    p.drive
        .insert_contract(&contract, BlockInfo::default(), true, None, VERSION)
        .unwrap();
    contract
}

/// What so many passes count through the largest note of such a contract with four tags, and through the
/// values of one that is sent: thirteen words of 32 characters, and the list.
fn content_of_a_note(passes: u32) -> (u64, u64) {
    let costs = PlatformVersion::latest().consensus.ordering.unwrap().costs;
    let bytes = 13 * 128 * passes / 1_024 * costs.document_kilobyte;
    let values = 14 * passes / 100 * costs.document_elements;
    ((bytes + values).into(), values.into())
}

/// The creation of a document of such a contract, with values that no other one has.
async fn indexed_note(
    contract: &DataContract,
    who: &Sender,
    nonce: IdentityNonce,
) -> (Document, Vec<u8>) {
    let document_type = contract.document_type_for_name("note").unwrap();
    let word = |place: u8| {
        let seed = [&who.identity.id().to_buffer()[..], &[nonce as u8, place]].concat();
        Value::Text(hex::encode(&hash_single(seed)[..8]))
    };
    let words = (0..9).map(|place| (format!("word{place}"), word(place)));
    let tags = document_type.schema()["properties"]["tags"]["maxItems"].to_integer::<u8>();
    let tags = (0..tags.unwrap()).map(|place| word(100 + place));
    let mut document: Document = DocumentV0 {
        owner_id: who.identity.id(),
        properties: words
            .chain([("tags".to_string(), Value::Array(tags.collect()))])
            .collect(),
        revision: Some(1),
        ..Default::default()
    }
    .into();
    let entropy = [nonce as u8; 32];
    document
        .set_id_for_creation(document_type, &entropy, nonce, VERSION)
        .unwrap();
    let create = BatchTransition::new_document_creation_transition_from_document(
        document.clone(),
        document_type,
        entropy,
        &who.critical_key,
        nonce,
        0,
        None,
        &who.signer,
        VERSION,
        None,
    );
    let create = create.await.unwrap().serialize_to_bytes().unwrap();
    (document, create)
}

/// An order of these transactions. Nobody who votes for it knows their contracts.
fn order_of(p: &mut Platform, transactions: &[Vec<u8>]) -> RequestProcessProposal {
    let raw = transactions.iter().map(|transaction| RawStateTransition {
        transaction: transaction.clone(),
        witness: None,
    });
    let version = PlatformVersion::latest();
    let order = process_at(&raw.collect::<Vec<_>>(), version);
    ready(p, version);
    let ordered = BlockOrder {
        protocol_version: PlatformVersion::latest().protocol_version,
        core_height: 1,
        transactions,
        witnesses: &[],
    };
    assert!(p.check_order(&p.core_rpc, ordered, None).unwrap());
    order
}

#[tokio::test]
async fn should_run_no_more_documents_of_an_order_than_there_is_time_for() {
    let mut p = platform();
    let contract = indexed(&p, 1, 1);
    let mut notes = Vec::new();
    for seed in 0..5 {
        let who = sender(&mut p, 45 + 15 * seed, dash_to_credits!(5.0));
        notes.push(indexed_note(&contract, &who, 1).await.1);
    }
    let own = run_cost(&p, &notes[0]);
    let fitting = (cost_limit() / own.with_later_blocks()) as usize;
    assert!(
        own.read > 0 && fitting > 1 && fitting < notes.len(),
        "{own:?}"
    );
    let to = sender(&mut p, 200, dash_to_credits!(5.0));
    let small = payment(&to, contract.id(), 1_000_000, 1).await;
    let pays_nobody = small.transaction.clone();
    let order = order_of(&mut p, &[notes.clone(), vec![pays_nobody]].concat());
    let app = ConsensusAbciApplication::new(&p.platform);
    let built = complete(&app, &order, &NOTHING, &go_on).unwrap();
    let places: Vec<_> = (0..fitting).collect();
    assert_eq!(kept(&built), places);

    // The block without the others is one that every node can run, in an order or not.
    let block = only(&order, &places);
    let accepted = (ProposalStatus::Accept, built.app_hash);
    assert_eq!(check(&app, &block), accepted);
    let serial = app.process_proposal(block).unwrap();
    assert_eq!((serial.status(), serial.app_hash), accepted);

    // Nobody is to blame for these, not even with a node that only took the block from others.
    let all = bytes_of(&order);
    let crowded: Vec<_> = (fitting..notes.len()).collect();
    assert_eq!(crowded_out(&p, &all, &places), crowded);
}

/// The same order at the next height whose block may run a long transition.
fn in_turn(p: &Platform, order: RequestProcessProposal) -> RequestProcessProposal {
    let height = next_long_turn(p);
    fast_forward_to_block(p, 1_003_000, height - 1, 1, 0, false);
    RequestProcessProposal {
        height: height as i64,
        ..order
    }
}

/// Which of these the block had no room for that has those at the places `kept`. It may have run a long
/// one.
fn crowded_out(p: &Platform, all: &[Vec<u8>], kept: &[usize]) -> Vec<usize> {
    crowded_out_at(p, next_long_turn(p), all, kept)
}

fn crowded_out_at(p: &Platform, height: u64, all: &[Vec<u8>], kept: &[usize]) -> Vec<usize> {
    let results = (0..all.len()).map(|place| kept.contains(&place).then_some(0));
    crowded_out_after(p, height, all, &results.collect::<Vec<_>>())
}

fn crowded_out_after(
    p: &Platform,
    height: u64,
    all: &[Vec<u8>],
    results: &[Option<u32>],
) -> Vec<usize> {
    let ran = RanOrder {
        order: order(all),
        height,
        results,
    };
    p.crowded_out(ran).unwrap()
}

fn bytes_of(order: &RequestProcessProposal) -> Vec<Vec<u8>> {
    order.txs.iter().map(|one| one.to_vec()).collect()
}

/// Whoever fills an order with these gets one block that takes long, and no more.
#[tokio::test]
async fn should_run_one_document_of_an_order_that_takes_longer_than_an_order_may() {
    let mut p = platform();
    let contract = indexed(&p, 1, 16);
    let mut all = Vec::new();
    for seed in 0..3 {
        let who = sender(&mut p, 45 + 15 * seed, dash_to_credits!(5.0));
        all.push(indexed_note(&contract, &who, 1).await.1);
    }
    let [rich, to] = [100, 200].map(|seed| sender(&mut p, seed, dash_to_credits!(5.0)));
    all.push(
        payment(&rich, to.identity.id(), 1_000_000, 1)
            .await
            .transaction,
    );
    assert!(run_cost(&p, &all[0]).with_later_blocks() > cost_limit());
    // In a block whose turn it is not, none runs, whoever ordered it, and nobody is to blame.
    let order = order_of(&mut p, &all);
    let app = ConsensusAbciApplication::new(&p.platform);
    let built = complete(&app, &order, &NOTHING, &go_on).unwrap();
    assert_eq!(kept(&built), [3]);
    assert_eq!(crowded_out_at(&p, 3, &all, &[3]), [0, 1, 2]);

    let order = in_turn(&p, order);
    let built = complete(&app, &order, &NOTHING, &go_on).unwrap();
    assert_eq!(kept(&built), [0, 3]);
    let block = only(&order, &[0, 3]);
    assert_eq!(
        check(&app, &block),
        (ProposalStatus::Accept, built.app_hash)
    );
    assert_eq!(crowded_out(&p, &all, &[0, 3]), [1, 2]);
}

#[tokio::test]
async fn should_count_what_goes_and_what_comes_in_the_indexes_of_a_document() {
    let mut p = platform();
    let contract = indexed(&p, 1, 4);
    let who = sender(&mut p, 45, dash_to_credits!(5.0));
    let (document, create) = indexed_note(&contract, &who, 1).await;
    let document_type = contract.document_type_for_name("note").unwrap();
    let mut new = document.clone();
    new.set_revision(Some(2));
    let key = &who.critical_key;
    let replace = BatchTransition::new_document_replacement_transition_from_document(
        new,
        document_type,
        key,
        2,
        0,
        None,
        &who.signer,
        VERSION,
        None,
    );
    let delete = BatchTransition::new_document_deletion_transition_from_document(
        document,
        document_type,
        key,
        2,
        0,
        None,
        &who.signer,
        VERSION,
        None,
    );
    let [replace, delete] = [replace.await, delete.await]
        .map(|one| run_cost(&p, &one.unwrap().serialize_to_bytes().unwrap()).read);
    let costs = PlatformVersion::latest().consensus.ordering.unwrap().costs;
    // The first index has one level and the last one two, the others three to ten. The first is the
    // only one with a single entry.
    let levels = 1 + 4 * (2 + (3..=10).sum::<u32>());
    let own = loads_of(&p, 1);
    let beyond = |cost: u32| own + u64::from(levels * cost - costs.batch_member);
    let (written, removed) = (costs.index_level_written, costs.index_level_removed);
    let passes = [
        costs.passes_of_a_change,
        costs.passes_of_a_deletion,
        costs.passes_of_a_creation,
    ];
    let [(changed, _), (deleted, _), (_, sent)] = passes.map(content_of_a_note);
    assert_eq!(run_cost(&p, &create).read, beyond(written) + sent);
    assert_eq!(replace, beyond(written + removed) + changed + sent);
    assert_eq!(delete, beyond(removed) + deleted);
    // 1 + 4 * 54 levels, at 750 and 1,200 microseconds, less the 3,050 that each document counts.
    assert_eq!(
        (beyond(written) - own, beyond(removed) - own),
        (159_700, 257_350)
    );
}

/// What moderators do to a document is no change of a batch.
#[test]
fn should_count_the_indexes_of_a_document_that_moderators_delete() {
    let p = platform();
    let contract = indexed(&p, 1, 4);
    let read = |id: u8, action: ContractUserModerationAction| {
        let one = ContractUserModerationTransitionV0 {
            data_contract_id: Identifier::from([id; 32]),
            action,
            ..Default::default()
        };
        let one = ContractUserModerationTransition::V0(one);
        let one = StateTransition::from(one).serialize_to_bytes().unwrap();
        run_cost(&p, &one).read
    };
    let delete = |id: u8| {
        let delete = ContractUserModerationAction::DeleteDocument {
            document_type_name: "note".to_string(),
            document_id: Identifier::default(),
            reason: Default::default(),
        };
        read(id, delete)
    };
    let costs = PlatformVersion::latest().consensus.ordering.unwrap().costs;
    let own = loads_of(&p, 1);
    let levels =
        document_type_weighted_index_levels(contract.document_type_for_name("note").unwrap());
    assert_eq!(
        delete(1),
        own + levels * u64::from(costs.index_level_removed)
            + content_of_a_note(costs.passes_of_a_deletion).0
    );
    assert_eq!(delete(2), 0, "no such contract exists");
    // The last approval of a team may delete a document, and looks at each of 31 moderators.
    let approve = ContractUserModerationAction::ApproveTeamAction {
        action_id: Identifier::default(),
    };
    assert_eq!(read(1, approve) - delete(1), 31 * u64::from(costs.address));
}

/// A contract with vouchers of so many indexes on 16 tags, and with orders that consume up to 32.
fn vouchers(indexes: u8, version: u32) -> DataContract {
    DataContract::from_json(vouchers_json(indexes, version), true, VERSION).unwrap()
}

fn vouchers_json(indexes: u8, version: u32) -> serde_json::Value {
    let word = |position: u8| json!({ "type": "string", "maxLength": 32, "position": position });
    let code = json!({
        "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
        "contentMediaType": "application/x.dash.dpp.identifier", "position": 0,
    });
    let tags = json!({
        "type": "array", "maxItems": 16, "position": 1,
        "items": { "type": "string", "minLength": 1, "maxLength": 32 },
    });
    let mut properties = serde_json::Map::from_iter([
        ("code".to_string(), code.clone()),
        ("tags".to_string(), tags),
    ]);
    let mut indices =
        vec![json!({ "name": "byCode", "properties": [{ "code": "asc" }], "unique": true })];
    for number in 0..9 {
        properties.insert(format!("word{number}"), word(number + 2));
        if number < indexes {
            indices.push(json!({
                "name": format!("index{number}"),
                "properties": [{ "tags": "asc" }, { format!("word{number}"): "asc" }],
            }));
        }
    }
    let required: Vec<_> = properties.keys().map(String::as_str).collect();
    let required = [&["$createdAtBlockHeight"], &required[..]].concat();
    let mut each = code;
    let one = each.as_object_mut().unwrap();
    one.remove("position");
    one.insert(
        "refersTo".to_string(),
        json!({
            "type": "deletableDocument", "documentType": "voucher", "findBy": { "code": "." },
            "where": { "$ownerId": "$ownerId" }, "constraints": { "minimumAgeBlocks": 1 },
            "consume": true,
        }),
    );
    json!({
        "$formatVersion": "1",
        "id": Identifier::from([1; 32]),
        "ownerId": Identifier::from([1; 32]),
        "version": version,
        "documentSchemas": {
            "voucher": {
                "type": "object", "documentsMutable": false, "canBeDeleted": true,
                "properties": properties, "indices": indices, "required": required,
                "additionalProperties": false,
            },
            "order": {
                "type": "object", "documentsMutable": false, "canBeDeleted": false,
                "properties": { "codes": {
                    "type": "array", "maxItems": 32, "position": 0, "items": each,
                } },
                "required": ["codes"],
                "additionalProperties": false,
            },
        },
    })
}

/// The creation of an order that consumes the first of the vouchers.
async fn order_of_vouchers(contract: &DataContract, who: &Sender, count: u8) -> Vec<u8> {
    let codes = (0..count).map(|code| Value::Identifier([code; 32]));
    let document_type = contract.document_type_for_name("order").unwrap();
    let mut document: Document = DocumentV0 {
        owner_id: who.identity.id(),
        properties: BTreeMap::from([("codes".to_string(), Value::Array(codes.collect()))]),
        ..Default::default()
    }
    .into();
    document
        .set_id_for_creation(document_type, &[7; 32], 1, VERSION)
        .unwrap();
    let create = BatchTransition::new_document_creation_transition_from_document(
        document,
        document_type,
        [7; 32],
        &who.critical_key,
        1,
        0,
        None,
        &who.signer,
        VERSION,
        None,
    );
    create.await.unwrap().serialize_to_bytes().unwrap()
}

/// Nothing ends a transition in the middle, so all others would wait. What a contract makes too long
/// while it waits goes too.
#[tokio::test]
async fn should_run_nothing_that_takes_longer_than_all_can_wait() {
    let mut p = platform_with_lock();
    let contract = vouchers(4, 1);
    p.drive
        .insert_contract(&contract, BlockInfo::default(), true, None, VERSION)
        .unwrap();
    let who = sender(&mut p, 45, dash_to_credits!(50.0));
    let voucher = contract.document_type_for_name("voucher").unwrap();
    for code in 0..32 {
        let words = (0..9).map(|number| (format!("word{number}"), Value::Text("a".to_string())));
        let own = [
            ("code".to_string(), Value::Identifier([code; 32])),
            (
                "tags".to_string(),
                Value::Array(vec![Value::Text("b".to_string())]),
            ),
        ];
        let document: Document = DocumentV0 {
            id: Identifier::from([100 + code; 32]),
            owner_id: who.identity.id(),
            properties: words.chain(own).collect(),
            created_at_block_height: Some(0),
            ..Default::default()
        }
        .into();
        let document = DocumentAndContractInfo {
            owned_document_info: OwnedDocumentInfo {
                document_info: DocumentInfo::DocumentRefInfo((&document, None)),
                owner_id: Some(who.identity.id().to_buffer()),
            },
            contract: &contract,
            document_type: voucher,
        };
        p.drive
            .add_document_for_contract(document, false, BlockInfo::default(), true, None, VERSION)
            .unwrap();
    }
    let all = order_of_vouchers(&contract, &who, 32).await;
    let to = sender(&mut p, 60, dash_to_credits!(1.0)).identity.id();
    let small = payment(&who, to, 1_000_000, 1).await.transaction;
    assert_eq!(check_transaction(&p, &all, false), (0, FOR_FEW_ORDERS));
    let turn = next_long_turn(&p);
    let chosen = |p: &Platform| {
        let waiting = [&all[..], &small];
        choose_for(p, turn, ENDLESS, &waiting, EarlierOrders::default())
    };
    assert_eq!(chosen(&p), [0, 1]);

    let contract = vouchers(9, 2);
    p.drive
        .update_contract(&contract, BlockInfo::default(), true, None, VERSION)
        .unwrap();
    let longest = u64::from(
        PlatformVersion::latest()
            .consensus
            .ordering
            .unwrap()
            .costs
            .longest,
    );
    assert!(run_cost(&p, &all).in_its_own_block() > longest);
    let code = ConsensusError::from(StateTransitionTakesTooLongError::new(2, 1)).code();
    for is_again in [false, true] {
        assert_eq!(check_transaction(&p, &all, is_again).0, code);
    }
    assert_eq!(chosen(&p), [1]);
    // Who owns the vouchers can still use them all, some at a time.
    let (mut few, mut more) = (Vec::new(), all.clone());
    for count in (10..32).rev() {
        few = order_of_vouchers(&contract, &who, count).await;
        if run_cost(&p, &few).in_its_own_block() <= longest {
            break;
        }
        more = few.clone();
    }
    assert!(run_cost(&p, &few).in_its_own_block() <= longest);
    assert!(run_cost(&p, &more).in_its_own_block() > longest);
    assert_eq!(check_transaction(&p, &few, false), (0, FOR_FEW_ORDERS));
    assert_eq!(check_transaction(&p, &more, false).0, code);

    // A block leaves them out, whoever ordered them, and nobody is to blame. Others go on.
    let ordered = [all, more, small];
    let order = order_of(&mut p, &ordered);
    assert_eq!(crowded_out(&p, &ordered, &[2]), [0, 1]);
    let app = ConsensusAbciApplication::new(&p.platform);
    let built = complete(&app, &order, &NOTHING, &go_on).unwrap();
    assert_eq!(kept(&built), [2]);
    let block = only(&order, &[2]);
    let accepted = (ProposalStatus::Accept, built.app_hash);
    assert_eq!(check(&app, &block), accepted);
    let serial = app.process_proposal(block).unwrap();
    assert_eq!((serial.status(), serial.app_hash), accepted);
}

/// A node that has just started finds the same as one that has had the contracts for long.
#[tokio::test]
async fn should_count_the_same_whatever_is_in_the_cache() {
    let mut p = platform_with_lock();
    let old = vouchers(1, 1);
    p.drive
        .insert_contract(&old, BlockInfo::default(), true, None, VERSION)
        .unwrap();
    let who = sender(&mut p, 45, dash_to_credits!(5.0));
    let one = order_of_vouchers(&old, &who, 3).await;
    run_cost(&p, &one);
    // The update adds a type.
    let mut content = vouchers_json(1, 2);
    content["documentSchemas"]["note"] = json!({
        "type": "object",
        "properties": { "text": { "type": "string", "maxLength": 50, "position": 0 } },
        "additionalProperties": false,
    });
    let new = DataContract::from_json(content, false, VERSION).unwrap();
    p.drive
        .update_contract(&new, BlockInfo::default(), true, None, VERSION)
        .unwrap();
    for seed in 0..5 {
        indexed(&p, 100 + seed, 2);
    }
    let known = (run_cost(&p, &one), kilobytes_of(&p, 1));
    p.drive.cache.data_contracts.clear();
    assert_eq!((run_cost(&p, &one), kilobytes_of(&p, 1)), known);
}

/// Every action on such a document looks at who somebody is and at what it has to pay.
#[test]
fn should_count_the_roles_and_the_prices_of_a_document() {
    let p = platform();
    let id = |byte: u8| Identifier::from([byte; 32]);
    let role = |contract: u8| {
        json!({
            "$formatVersion": "0",
            "contractId": id(contract),
            "documentType": "member",
            "findBy": { "identityId": "$actorId" },
        })
    };
    let content = json!({
        "$formatVersion": "1",
        "id": id(9),
        "ownerId": id(8),
        "version": 1,
        "config": { "$formatVersion": "3", "roles": { "editor": role(5), "author": role(7) } },
        "documentSchemas": { "note": {
            "type": "object",
            "properties": { "text": { "type": "string", "maxLength": 9, "position": 0 } },
            "tokenCost": {
                "create": { "contractId": id(6), "tokenPosition": 0, "amount": 1, "effect": 0 },
            },
            "permissions": {
                "editorsPost": { "roles": "@editor", "actions": ["create"], "fields": ["*"] },
                "authorsPost": { "roles": "@author", "actions": ["create"], "fields": ["*"] },
            },
            "additionalProperties": false,
        } },
    });
    let contract = DataContract::from_json(content, false, VERSION).unwrap();
    p.drive
        .insert_contract(&contract, BlockInfo::default(), true, None, VERSION)
        .unwrap();
    let base = DocumentBaseTransitionV0 {
        document_type_name: "note".to_string(),
        data_contract_id: id(9),
        ..Default::default()
    };
    let delete = DocumentDeleteTransition::V0(DocumentDeleteTransitionV0 { base: base.into() });
    let batch = BatchTransitionV1 {
        transitions: vec![BatchedTransition::Document(delete.into())],
        ..Default::default()
    };
    let batch = StateTransition::from(BatchTransition::V1(batch));
    let costs = PlatformVersion::latest().consensus.ordering.unwrap().costs;
    let own = loads_of(&p, 9);
    // Two roles, whose contracts do not exist, and neither does the one of the token.
    let read = own + u64::from(2 * costs.reference + 3 * costs.contract_loaded);
    let found = run_cost(&p, &batch.serialize_to_bytes().unwrap()).read;
    assert_eq!(found, read.saturating_sub(costs.batch_member.into()));
    assert!(found > 0, "{read}");
}

/// A platform with documents that take longer than an order may, each of somebody else. All pass.
async fn long_ones(count: u64) -> (Platform, DataContract, Vec<Vec<u8>>) {
    let mut p = platform_with_lock();
    let contract = indexed(&p, 1, 16);
    let mut long = Vec::new();
    for seed in 0..count {
        let who = sender(&mut p, 45 + 15 * seed, dash_to_credits!(5.0));
        let (_, note) = indexed_note(&contract, &who, 1).await;
        assert_eq!(check_transaction(&p, &note, false), (0, FOR_FEW_ORDERS));
        long.push(note);
    }
    (p, contract, long)
}

/// The first height from here on whose order may have any one of these, however many trees it creates that
/// expire.
fn next_long_turn(p: &Platform) -> u64 {
    let last = p.state.load().last_committed_block_height();
    (last / 32 + 1) * 32
}

const ENDLESS: Few = Few {
    count: usize::MAX,
    is_late: false,
};

#[tokio::test]
async fn should_order_few_documents_that_take_longer_than_an_order_may() {
    let (mut p, contract, long) = long_ones(2).await;
    // Whoever has just enough for one pays in a block that nothing else runs before.
    let needs = asked(&p, &long[0]);
    let poor = sender(&mut p, 75, needs);
    let (_, unpaid) = indexed_note(&contract, &poor, 1).await;
    // It would wait for ever.
    let code = IdentityInsufficientBalanceError::new(poor.identity.id(), needs, needs + 1);
    let code = ConsensusError::from(code).code();
    assert_eq!(check_transaction(&p, &unpaid, false).0, code);
    let turn = next_long_turn(&p);
    let chosen = |height, waiting: &[&Vec<u8>], left_out: &[Vec<u8>]| {
        let waiting: Vec<_> = waiting.iter().map(|one| one.as_slice()).collect();
        let earlier = EarlierOrders {
            open: &[],
            left_out,
        };
        choose_for(&p, height, ENDLESS, &waiting, earlier)
    };
    let waiting = [&unpaid, &long[0], &long[1]];
    for height in turn - 7..turn {
        assert_eq!(chosen(height, &waiting, &[]), [] as [usize; 0], "{height}");
    }
    assert_eq!(chosen(turn, &waiting, &[]), [1]);
    assert_eq!(chosen(turn, &waiting, &long[..1]), [2]);
    assert_eq!(chosen(turn, &waiting[..1], &[]), [] as [usize; 0]);
}

/// An update of a contract by somebody with so much, which skips a version, so that a block refuses it.
/// It has 60 kB and takes nearly all the time of an order.
async fn refused_update(p: &mut Platform, seed: u64, balance: Credits) -> (Identifier, Vec<u8>) {
    let version = PlatformVersion::latest();
    let owner = sender(p, seed, balance);
    let id = owner.identity.id();
    let content = json!({
        "$formatVersion": "1", "id": id, "ownerId": id, "version": 1,
        "documentSchemas": { "note": object(strings(1, None)) },
    });
    let mut contract = DataContract::from_json(content, true, version).unwrap();
    p.drive
        .insert_contract(&contract, BlockInfo::default(), true, None, version)
        .unwrap();
    let extra = object(strings(1, Some(&"x".repeat(60_000))));
    contract
        .set_document_schema("extra", extra.into(), true, &mut vec![], version)
        .unwrap();
    contract.set_version(3);
    let identity = owner.identity.clone().into_partial_identity_info();
    let update = DataContractUpdateTransition::new_from_data_contract(
        contract,
        &identity,
        owner.critical_key.id(),
        1,
        0,
        &owner.signer,
        version,
        None,
    );
    (id, update.await.unwrap().serialize_to_bytes().unwrap())
}

#[tokio::test]
async fn should_run_and_charge_a_long_contract_only_for_who_can_pay_for_sure() {
    let version = PlatformVersion::latest();
    let mut p = platform_with_lock();
    let (_, update) = refused_update(&mut p, 45, dash_to_credits!(5.0)).await;
    assert!(run_cost(&p, &update).is_long(&version.consensus.ordering.unwrap().costs));
    let needs = cost(&p, &update);

    let (poor, unpaid) = refused_update(&mut p, 75, needs - 1).await;
    let error = IdentityInsufficientBalanceError::new(poor, needs - 1, needs);
    let error = ConsensusError::from(error);
    assert_eq!(error.code(), 40210);
    let info = error.response_info_with_item_index(None, version).unwrap();
    assert_eq!(refusal(&p, &unpaid), (40210, info));
    let turn = next_long_turn(&p);
    let chosen = |one: &Vec<u8>| choose_for(&p, turn, ENDLESS, &[one], EarlierOrders::default());
    assert_eq!(chosen(&unpaid), [] as [usize; 0]);
    let balance = p
        .drive
        .fetch_identity_balance(poor.to_buffer(), None, version);
    assert_eq!(balance.unwrap(), Some(needs - 1));

    let (owner, paid) = refused_update(&mut p, 105, needs).await;
    assert_eq!(check_transaction(&p, &paid, false), (0, FOR_FEW_ORDERS));
    let chosen = choose_for(&p, turn, ENDLESS, &[&paid], EarlierOrders::default());
    assert_eq!(chosen, [0]);
    let transaction = p.drive.grove.start_transaction();
    let ran = p
        .process_raw_state_transitions(
            &[paid],
            &p.state.load(),
            &BlockInfo::default(),
            &transaction,
            version,
            true,
            None,
        )
        .unwrap();
    assert!(matches!(
        ran.execution_results().as_slice(),
        [StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::BasicError(BasicError::InvalidDataContractVersionError(_)),
            ..
        }]
    ));
    let left = p
        .drive
        .fetch_identity_balance(owner.to_buffer(), Some(&transaction), version);
    let left = left.unwrap().unwrap();
    // The bytes that the chain keeps for ever cost 6,750 credits each.
    assert!((60_000 * 6_750..needs).contains(&(needs - left)), "{left}");
}

/// They wait for few orders if others can go beside them, however many of these there are.
#[tokio::test]
async fn should_order_others_beside_a_document_that_takes_long() {
    let (mut p, _, long) = long_ones(1).await;
    let to = sender(&mut p, 1000, dash_to_credits!(1.0)).identity.id();
    let mut waiting = Vec::new();
    for seed in 0..10 {
        let who = sender(&mut p, 1100 + 15 * seed, dash_to_credits!(5.0));
        waiting.extend(payments_of(&who, to, 1..23).await);
    }
    for one in &waiting {
        assert_eq!(check_transaction(&p, one, false), (0, 0));
    }
    let needs = asked(&p, &waiting[0]);
    let poor = sender(&mut p, 2000, needs);
    waiting.extend(payments_of(&poor, to, 1..2).await);
    let doubtful = waiting.len() - 1;
    assert_eq!(check_transaction(&p, &waiting[doubtful], false).1, i64::MIN);
    waiting.extend(long);
    let offers = waiting.iter().map(Vec::as_slice).enumerate();
    let offers: Vec<_> = offers.map(|(at, one)| (one, at == doubtful)).collect();
    let chosen = |height| choose_from(&p, height, ENDLESS, &offers, EarlierOrders::default());
    let turn = next_long_turn(&p);
    let (with, without) = (chosen(turn), chosen(turn + 1));
    assert_eq!(with[with.len() - 2..], [doubtful, doubtful + 1]);
    assert_eq!(without.last(), Some(&doubtful));
    assert!(with.len() > without.len() * 9 / 10);

    // All that is chosen has room in its block too.
    let cost = |chosen: &[usize]| -> u64 {
        let costs = chosen.iter().map(|at| run_cost(&p, &waiting[*at]));
        costs.map(|cost| cost.stated).sum()
    };
    assert!(cost(&without) <= cost_limit());
    let these: Vec<_> = with.iter().map(|at| waiting[*at].clone()).collect();
    let is_good = p.check_order(&p.core_rpc, self::order(&these), None);
    assert!(is_good.unwrap() && cost(&with) <= cost_limit());
    let all: Vec<_> = (0..these.len()).collect();
    assert_eq!(crowded_out(&p, &these, &all), [] as [usize; 0]);
}

/// How long a node needs for a transition is in its log and in nothing else.
#[tokio::test]
async fn should_choose_and_run_the_same_on_a_node_that_is_slow() {
    let run = async |delay: u64| {
        let mut p = platform();
        let to = sender(&mut p, 45, dash_to_credits!(1.0)).identity.id();
        let who = sender(&mut p, 60, dash_to_credits!(1.0));
        let payments = payments_of(&who, to, 1..6).await;
        let order = order_of(&mut p, &payments);
        let app = ConsensusAbciApplication::new(&p.platform);
        test_fault_injection::DELAY.set(Duration::from_millis(delay));
        let built = complete(&app, &order, &NOTHING, &go_on).unwrap();
        let checked = check(&app, &only(&order, &kept(&built)));
        test_fault_injection::DELAY.set(Duration::ZERO);
        assert_eq!(checked, (ProposalStatus::Accept, built.app_hash.to_vec()));
        let offers: Vec<_> = payments.iter().map(|one| (one.as_slice(), false)).collect();
        let chosen = choose_from(&p, 5, ENDLESS, &offers, EarlierOrders::default());
        let has_line = p.slow_runs.has_written();
        ((kept(&built), checked, chosen), has_line)
    };
    let (usual, _) = run(0).await;
    assert_eq!(usual.0, [0, 1, 2, 3, 4]);
    assert_eq!(run(60).await, (usual, true));
}

/// What a block leaves out follows from the state, and not from what the node still has in memory of its
/// contracts: nothing, one large contract at a time, or all.
#[tokio::test]
async fn should_leave_out_the_same_with_any_cache_for_contracts() {
    let version = PlatformVersion::latest();
    let run = async |memory: u64, is_warm: bool| {
        let mut p = platform();
        p.platform.drive.cache.data_contracts =
            DataContractCache::with_memory_budget(500, 500, memory);
        let mut people = Vec::new();
        for seed in 0..8 {
            people.push(sender(&mut p, 45 + 15 * seed, dash_to_credits!(5.0)));
        }
        let insert = |id: u8, mut content: serde_json::Value| {
            content["$formatVersion"] = "1".into();
            content["id"] = json!(Identifier::from([id; 32]));
            content["ownerId"] = json!(people[0].identity.id());
            content["version"] = 1.into();
            // The large ones are stored as contracts were before protocol version 16.
            let version = if id < 100 { version } else { VERSION };
            let contract = DataContract::from_json(content, false, version).unwrap();
            p.drive
                .insert_contract(&contract, BlockInfo::default(), true, None, version)
                .unwrap();
            contract
        };
        let large = [100, 101].map(|id| insert(id, one_definition_in_many_places(1)).id());
        let note = |target: &str| {
            json!({ "note": {
                "type": "object",
                "properties": { "of": {
                    "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
                    "contentMediaType": "application/x.dash.dpp.identifier",
                    "position": 0, "refersTo": { "type": target },
                } },
                "additionalProperties": false,
            } })
        };
        let naming = insert(1, json!({ "documentSchemas": note("contract") }));
        let mut changing = insert(2, json!({ "documentSchemas": note("identity") }));
        let create = async |contract: &DataContract, who: &Sender, of: Identifier| {
            let document_type = contract.document_type_for_name("note").unwrap();
            let mut document: Document = DocumentV0 {
                owner_id: who.identity.id(),
                properties: BTreeMap::from([("of".to_string(), Value::Identifier(of.to_buffer()))]),
                ..Default::default()
            }
            .into();
            document
                .set_id_for_creation(document_type, &[7; 32], 1, version)
                .unwrap();
            let create = BatchTransition::new_document_creation_transition_from_document(
                document,
                document_type,
                [7; 32],
                &who.critical_key,
                1,
                0,
                None,
                &who.signer,
                version,
                None,
            );
            create.await.unwrap().serialize_to_bytes().unwrap()
        };
        let who = people[7].identity.id();
        let before = create(&changing, &people[1], who).await;
        let extra = object(strings(1, Some(&"x".repeat(5_000))));
        changing
            .set_document_schema("extra", extra.into(), true, &mut vec![], version)
            .unwrap();
        changing.set_version(2);
        let owner = people[0].identity.clone().into_partial_identity_info();
        let update = DataContractUpdateTransition::new_from_data_contract(
            changing.clone(),
            &owner,
            people[0].critical_key.id(),
            1,
            0,
            &people[0].signer,
            version,
            None,
        );
        let update = update.await.unwrap().serialize_to_bytes().unwrap();
        let order = [
            before,
            create(&naming, &people[2], large[0]).await,
            update,
            create(&changing, &people[3], who).await,
            create(&naming, &people[4], large[1]).await,
            create(&naming, &people[5], large[0]).await,
            create(&naming, &people[6], large[1]).await,
        ];
        let counts = order.each_ref().map(|one| run_cost(&p, one));
        let order = order_of(&mut p, &order);
        if !is_warm {
            p.drive.cache.data_contracts.clear();
        }
        let app = ConsensusAbciApplication::new(&p.platform);
        let built = complete(&app, &order, &NOTHING, &go_on).unwrap();
        (kept(&built), built.app_hash, counts)
    };
    let all = run(u64::MAX, true).await;
    assert_eq!(all.0, [0, 1, 2, 3, 4, 5]);
    // None, one of the large ones, and what a node has by default.
    for megabytes in [0, 20, 256] {
        for is_warm in [false, true] {
            let one = run(megabytes * 1024 * 1024, is_warm).await;
            assert_eq!(one, all, "{megabytes}, {is_warm}");
        }
    }
}

/// Thirty lists of 1,024 numbers each, or fewer.
fn long_lists(count: usize) -> serde_json::Map<String, serde_json::Value> {
    let list = |position: usize| {
        let list = json!({
            "type": "array", "maxItems": 1_024, "position": position,
            "items": { "type": "integer", "minimum": 0, "maximum": 200 },
        });
        (format!("list{position}"), list)
    };
    (0..count).map(list).collect()
}

/// A document can be small and make a block read, change or delete large ones.
#[tokio::test]
async fn should_count_the_large_documents_that_a_block_goes_through() {
    let version = PlatformVersion::latest();
    let costs = version.consensus.ordering.unwrap().costs;
    let mut p = platform_with_lock();
    let who = sender(&mut p, 45, dash_to_credits!(5.0));
    let id = |position: usize| {
        json!({
            "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
            "contentMediaType": "application/x.dash.dpp.identifier", "position": position,
        })
    };
    let referring = |target: serde_json::Value| {
        let mut one = id(0);
        one["refersTo"] = target;
        let mut one = object(serde_json::Map::from_iter([
            ("of".to_string(), one),
            ("beside".to_string(), id(1)),
        ]));
        one["documentsMutable"] = false.into();
        one
    };
    let with = |mut schema: serde_json::Value, more: serde_json::Value| {
        for (key, value) in more.as_object().unwrap() {
            schema[key] = value.clone();
        }
        schema
    };
    let kept = json!({ "canBeDeleted": false, "documentsMutable": false });
    let mut coded = long_lists(20);
    coded.insert("code".to_string(), id(20));
    let mut known = long_lists(20);
    known.insert(
        "members".to_string(),
        json!({ "type": "array", "maxItems": 256, "position": 20, "items": {
            "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
            "contentMediaType": "application/x.dash.dpp.identifier",
        } }),
    );
    let mut each = id(0);
    each.as_object_mut().unwrap().remove("position");
    each["refersTo"] = json!({ "type": "permanentDocument", "documentType": "large" });
    let several = json!({ "of": { "type": "array", "maxItems": 8, "position": 0, "items": each } });
    let found = |more: serde_json::Value| {
        with(
            json!({
                "type": "deletableDocument", "documentType": "coded", "findBy": { "code": "." },
                "where": { "$ownerId": "$ownerId" }, "constraints": { "minimumAgeBlocks": 1 },
            }),
            more,
        )
    };
    let filed = with(
        referring(json!({ "type": "permanentDocument", "documentType": "large" })),
        json!({ "indices": [{ "name": "by", "properties": [{ "of.$ownerId": "asc" }] }] }),
    );
    let content = json!({
        "$formatVersion": "1",
        "id": Identifier::from([1; 32]),
        "ownerId": who.identity.id(),
        "version": 1,
        "documentSchemas": {
            "large": with(object(long_lists(20)), kept.clone()),
            "known": with(object(known), kept),
            "coded": with(object(coded), json!({
                "documentsMutable": false,
                "indices": [{ "name": "code", "properties": [{ "code": "asc" }], "unique": true }],
                "required": ["$createdAtBlockHeight", "code"],
            })),
            "nothing": referring(json!({ "type": "identity" })),
            "one": referring(json!({ "type": "permanentDocument", "documentType": "large" })),
            "filed": filed.clone(),
            "filedtoo": filed,
            "several": object(several.as_object().unwrap().clone()),
            "found": referring(found(json!({}))),
            "consuming": referring(found(json!({ "consume": true }))),
            "listed": referring(json!({
                "type": "permanentDocument", "documentType": "known",
                "findBy": { "$id": "beside" }, "inList": "members",
            })),
            "changing": with(object(long_lists(20)), json!({
                "documentsMutable": true, "transferable": 1, "tradeMode": 1,
            })),
            "recorded": with(object(long_lists(20)), json!({
                "documentsMutable": true, "transferable": 1, "tradeMode": 1,
                "keepsTransferHistory": true, "keepsPurchaseHistory": true,
                "keepsPricingHistory": true,
            })),
        },
    });
    let contract = DataContract::from_json(content, true, version).unwrap();
    p.drive
        .insert_contract(&contract, BlockInfo::default(), true, None, version)
        .unwrap();
    let (key, signer) = (&who.critical_key, &who.signer);
    let document = |name: &str, properties: BTreeMap<String, Value>| {
        let document_type = contract.document_type_for_name(name).unwrap();
        let mut document: Document = DocumentV0 {
            owner_id: who.identity.id(),
            properties,
            revision: Some(1),
            ..Default::default()
        }
        .into();
        document
            .set_id_for_creation(document_type, &[7; 32], 1, version)
            .unwrap();
        (document, document_type)
    };
    // Beside what is stated for a document. The first 3,050 microseconds are covered by that.
    let read = |one: StateTransition| {
        let one = run_cost(&p, &one.serialize_to_bytes().unwrap());
        one.read
    };
    let value = Value::Identifier([3; 32]);
    let create = async |name: &str, properties: BTreeMap<String, Value>| {
        let (document, document_type) = document(name, properties);
        let create = BatchTransition::new_document_creation_transition_from_document(
            document,
            document_type,
            [7; 32],
            key,
            1,
            0,
            None,
            signer,
            version,
            None,
        );
        read(create.await.unwrap())
    };
    let of = |values: usize| match values {
        0 => value.clone(),
        _ => Value::Array(vec![value.clone(); values]),
    };
    let refer = async |name: &str, values: usize| {
        let of = BTreeMap::from([("of".to_string(), of(values))]);
        create(name, of).await
    };
    // Twenty lists of 1,024 elements, and the lists themselves, at 0.04 microseconds each.
    let pass = |passes: u32| {
        let elements = u64::from(20 * 1_025 * passes) / 100 * u64::from(costs.document_elements);
        let bytes = u64::from(20 * passes) * u64::from(costs.document_kilobyte);
        elements + bytes
    };
    let near = |found: u64, expected: u64| {
        let difference = found.abs_diff(expected);
        assert!(difference <= 40, "{found} is not about {expected}");
    };
    near(refer("nothing", 0).await, 0);
    near(refer("one", 0).await, pass(1));
    // Eight look-ups and the contract itself are more than what is stated for each document.
    let own = loads_of(&p, 1);
    let beyond = 8 * u64::from(costs.reference) + own - u64::from(costs.batch_member);
    near(refer("several", 8).await, pass(8) + beyond);
    near(refer("found", 0).await, pass(1));
    // The document that goes has one index entry.
    let beyond = u64::from(costs.reference + costs.index_level_removed) + own;
    let beyond = beyond.saturating_sub(costs.batch_member.into());
    near(
        refer("consuming", 0).await,
        pass(1 + costs.passes_of_a_deletion) + beyond,
    );
    near(refer("listed", 0).await, pass(1));
    // Its entry in the index is found by the owner of the document that it refers to.
    let (filed, document_type) =
        document("filed", BTreeMap::from([("of".to_string(), value.clone())]));
    let delete = BatchTransition::new_document_deletion_transition_from_document(
        filed,
        document_type,
        key,
        1,
        0,
        None,
        signer,
        version,
        None,
    );
    near(read(delete.await.unwrap()), pass(1) + beyond);
    // The last approval of a team deletes one document, of whatever type.
    let approve = ContractUserModerationTransitionV0 {
        data_contract_id: contract.id(),
        action: ContractUserModerationAction::ApproveTeamAction {
            action_id: Identifier::default(),
        },
        ..Default::default()
    };
    let approved = read(ContractUserModerationTransition::V0(approve).into());
    let counted = own
        + 31 * u64::from(costs.address)
        + u64::from(costs.reference + costs.index_level_removed)
        + pass(costs.passes_of_a_deletion + 1);
    assert!((counted..counted + 200).contains(&approved), "{approved}");

    let lists = (0..20).map(|list| (format!("list{list}"), Value::Array(vec![Value::U8(1); 100])));
    let few = lists.collect::<BTreeMap<_, _>>();
    let sent =
        20 * 101 * u64::from(costs.passes_of_a_creation) / 100 * u64::from(costs.document_elements);
    near(create("changing", few.clone()).await, sent);
    let changed = pass(costs.passes_of_a_change);
    let recorded = 11 * u64::from(costs.index_level_written) + own - u64::from(costs.batch_member);
    for (name, more) in [("changing", 0), ("recorded", recorded)] {
        let (mut new, document_type) = document(name, few.clone());
        new.set_revision(Some(2));
        let delete = BatchTransition::new_document_deletion_transition_from_document(
            new.clone(),
            document_type,
            key,
            1,
            0,
            None,
            signer,
            version,
            None,
        );
        near(
            read(delete.await.unwrap()),
            pass(costs.passes_of_a_deletion),
        );
        let replace = BatchTransition::new_document_replacement_transition_from_document(
            new.clone(),
            document_type,
            key,
            1,
            0,
            None,
            signer,
            version,
            None,
        );
        near(read(replace.await.unwrap()), changed + sent);
        let transfer = BatchTransition::new_document_transfer_transition_from_document(
            new.clone(),
            document_type,
            Identifier::from([9; 32]),
            key,
            1,
            0,
            None,
            signer,
            version,
            None,
        );
        near(read(transfer.await.unwrap()), changed + more);
        let price = BatchTransition::new_document_update_price_transition_from_document(
            new,
            document_type,
            1_000,
            key,
            1,
            0,
            None,
            signer,
            version,
            None,
        );
        near(read(price.await.unwrap()), changed + more);
    }
}

/// A block looks a token up, and its contract, for each property that it generates from one.
#[tokio::test]
async fn should_count_the_contracts_of_tokens_that_properties_tell_about() {
    let version = PlatformVersion::latest();
    let costs = version.consensus.ordering.unwrap().costs;
    let mut p = platform_with_lock();
    let who = sender(&mut p, 45, dash_to_credits!(5.0));
    let issuer = sender(&mut p, 60, dash_to_credits!(5.0));
    let (token_contract, token) = create_token_contract_with_owner_identity(
        &mut p,
        issuer.identity.id(),
        None::<fn(&mut TokenConfiguration)>,
        None,
        None,
        None,
        version,
    );
    let read = async |count: usize| {
        let mut properties = serde_json::Map::from_iter([(
            "token".to_string(),
            json!({
                "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
                "contentMediaType": "application/x.dash.dpp.identifier", "position": 0,
            }),
        )]);
        for number in 1..=count {
            let decimals = json!({
                "type": "integer", "minimum": 0, "maximum": 255, "position": number,
                "generatedFrom": { "function": "sys.tokens.decimals", "params": ["token"] },
            });
            properties.insert(format!("decimals{number}"), decimals);
        }
        let mut note = object(properties);
        note["documentsMutable"] = true.into();
        let id = Identifier::from([count as u8; 32]);
        let content = json!({
            "$formatVersion": "1", "id": id, "ownerId": who.identity.id(), "version": 1,
            "documentSchemas": { "note": note },
        });
        let contract = DataContract::from_json(content, true, version).unwrap();
        p.drive
            .insert_contract(&contract, BlockInfo::default(), true, None, version)
            .unwrap();
        let document_type = contract.document_type_for_name("note").unwrap();
        let token = Value::Identifier(token.to_buffer());
        let mut document: Document = DocumentV0 {
            owner_id: who.identity.id(),
            properties: BTreeMap::from([("token".to_string(), token)]),
            revision: Some(1),
            ..Default::default()
        }
        .into();
        document
            .set_id_for_creation(document_type, &[7; 32], 1, version)
            .unwrap();
        let create = BatchTransition::new_document_creation_transition_from_document(
            document,
            document_type,
            [7; 32],
            &who.critical_key,
            1,
            0,
            None,
            &who.signer,
            version,
            None,
        );
        let create = create.await.unwrap().serialize_to_bytes().unwrap();
        run_cost(&p, &create).read - load_of(&contract_of(&p, *id.as_bytes()), &costs)
    };
    // It stays in the cache.
    let each = u64::from(costs.reference + costs.contract_loaded);
    assert_eq!(read(20).await - read(10).await, 10 * each);
}

/// A contract is stored with each definition once, and each load writes them all out. A key that is bound
/// to one loads it whenever somebody adds the key, disables it or changes its limits.
#[tokio::test]
async fn should_count_what_a_contract_unpacks_to_for_each_key_that_is_bound_to_it() {
    let version = PlatformVersion::latest();
    let costs = version.consensus.ordering.unwrap().costs;
    let mut p = platform_with_lock();
    let place = json!({ "place": { "$ref": "#/$defs/shared", "position": 0 } });
    let one = object(place.as_object().unwrap().clone());
    let schemas = (0..60).map(|index| (format!("type{index}"), one.clone()));
    let contract = json!({
        "$formatVersion": "1",
        "id": Identifier::from([7; 32]),
        "ownerId": Identifier::from([1; 32]),
        "version": 1,
        "schemaDefs": { "shared": {
            "type": "object",
            "properties": strings(100, None),
            "additionalProperties": false,
        } },
        "documentSchemas": schemas.collect::<serde_json::Map<_, _>>(),
    });
    let contract = DataContract::from_json(contract, false, version).unwrap();
    // As a transition brings it.
    let sent = DataContractInSerializationFormat::try_from_data_contract_for_transition(
        &contract, version,
    );
    let contract =
        DataContract::try_from_platform_versioned(sent.unwrap(), true, &mut vec![], version)
            .unwrap();
    p.drive
        .insert_contract(&contract, BlockInfo::default(), true, None, version)
        .unwrap();
    assert!(kilobytes_of(&p, 7) < 10);
    let load = load_of(&contract_of(&p, [7; 32]), &costs);
    assert!(load > 60 * 100 * u64::from(costs.contract_property_built));
    let again = load - u64::from(costs.contracts_kept);
    let bounds = Some(ContractBounds::SingleContract {
        id: Identifier::from([7; 32]),
    });
    let mut who = sender(&mut p, 45, dash_to_credits!(1.0));
    for id in [10, 11] {
        setup_add_key_to_identity(
            &mut p,
            &mut who.identity,
            &mut who.signer,
            u64::from(id),
            id,
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            KeyType::ECDSA_SECP256K1,
            bounds.clone(),
        );
    }
    let new = |id: u32| {
        IdentityPublicKeyInCreation::V0(IdentityPublicKeyInCreationV0 {
            id,
            contract_bounds: bounds.clone(),
            ..Default::default()
        })
    };
    let update = |new: Vec<IdentityPublicKeyInCreation>, disable: &[u32]| {
        IdentityUpdateTransition::V0(IdentityUpdateTransitionV0 {
            identity_id: who.identity.id(),
            add_public_keys: new,
            disable_public_keys: disable.to_vec(),
            ..Default::default()
        })
    };
    let limits = IdentityKeyLimitsUpdateTransition::V0(IdentityKeyLimitsUpdateTransitionV0 {
        identity_id: who.identity.id(),
        key_id: 10,
        ..Default::default()
    });
    let cases: [(u64, StateTransition); 5] = [
        (1, update(vec![new(20)], &[]).into()),
        (2, update(vec![new(20), new(21)], &[]).into()),
        (2, update(vec![], &[10, 11]).into()),
        (0, update(vec![], &[0, 99]).into()),
        (1, limits.into()),
    ];
    for (keys, transition) in cases {
        let read = run_cost(&p, &transition.serialize_to_bytes().unwrap()).read;
        // The first loads it for all, and as often as each can need it beside that.
        let first = keys.min(1) * (load + 2 * again) + keys.saturating_sub(1) * again;
        let each = u64::from(costs.contract_loaded) + 4 * again;
        assert_eq!(read, first + keys * each, "{keys}");
    }
}

/// Who had no room is found by the same count as in the block, which knows the signatures.
#[test]
fn should_count_signatures_beside_the_transactions_to_find_who_had_no_room() {
    let version = PlatformVersion::latest();
    let costs = version.consensus.ordering.unwrap().costs;
    let p = platform();
    let split = (0..60).map(|nonce| {
        let transfer = IdentityCreditTransferTransitionV0 {
            nonce,
            signature: vec![1; SIGNATURE_SIZE].into(),
            ..Default::default()
        };
        let transfer = IdentityCreditTransferTransition::V0(transfer).into();
        let split = RawStateTransition::split(&transfer, None, version).unwrap();
        (split.transaction, split.witness.unwrap())
    });
    let (transactions, witnesses): (Vec<_>, Vec<_>) = split.unzip();
    let size = transactions[0].len() + witnesses[0].len();
    let kilobytes = size.div_ceil(1_024) as u64 * u64::from(costs.kilobyte);
    let each = u64::from(costs.transition) + kilobytes + u64::from(costs.curve_signature);
    let fit = (cost_limit() / each) as usize;
    assert!(fit < 50);
    let results: Vec<_> = (0..60).map(|place| (place < fit).then_some(0)).collect();
    let ran = RanOrder {
        order: BlockOrder {
            witnesses: &witnesses,
            ..order(&transactions)
        },
        height: 3,
        results: &results,
    };
    let crowded: Vec<_> = (fit..60).collect();
    assert_eq!(p.crowded_out(ran).unwrap(), crowded);
}

/// A contract sends a definition once, and a block writes it out in each type that refers to it.
#[tokio::test]
async fn should_count_what_a_contract_unpacks_to() {
    let version = PlatformVersion::latest();
    let costs = version.consensus.ordering.unwrap().costs;
    let mut p = platform_with_lock();
    let owner = sender(&mut p, 45, dash_to_credits!(100.0));
    let count = async |types: usize, properties: u32| {
        let place = json!({ "place": { "$ref": "#/$defs/shared", "position": 0 } });
        let one = object(place.as_object().unwrap().clone());
        let schemas = (0..types).map(|index| (format!("type{index}"), one.clone()));
        let contract = json!({
            "$formatVersion": "1",
            "id": Identifier::from([1; 32]),
            "ownerId": owner.identity.id(),
            "version": 1,
            "schemaDefs": { "shared": {
                "type": "object",
                "properties": strings(properties, None),
                "additionalProperties": false,
            } },
            "documentSchemas": schemas.collect::<serde_json::Map<_, _>>(),
        });
        let mut contract = DataContract::from_json(contract, false, version).unwrap();
        let create = DataContractCreateTransition::new_from_data_contract(
            contract.clone(),
            1,
            &owner.identity.clone().into_partial_identity_info(),
            owner.critical_key.id(),
            &owner.signer,
            version,
            None,
        )
        .await;
        let create = create.unwrap().serialize_to_bytes().unwrap();
        // The largest is refused, as its types take too much room.
        let old = p
            .drive
            .insert_contract(&contract, BlockInfo::default(), true, None, version);
        assert_eq!(old.is_ok(), types < 100);
        p.drive.cache.data_contracts.clear();
        contract.increment_version();
        let update = DataContractUpdateTransition::new_from_data_contract(
            contract,
            &owner.identity.clone().into_partial_identity_info(),
            owner.critical_key.id(),
            1,
            0,
            &owner.signer,
            version,
            None,
        )
        .await;
        let update = update.unwrap().serialize_to_bytes().unwrap();
        let read = run_cost(&p, &create).read;
        let changed = run_cost(&p, &update).read;
        assert_eq!(
            changed,
            read + loads_of(&p, 1),
            "a block loads the old one too"
        );
        (create.len(), read)
    };
    let kilobyte = u64::from(costs.contract_unpacked_kilobyte);
    let (_, once) = count(1, 100).await;
    let (sent, often) = count(60, 100).await;
    let (_, most) = count(400, 100).await;
    // One kilobyte more or less, since each is rounded up.
    let each = often / 60;
    assert!(
        once.abs_diff(each) <= kilobyte,
        "{once} is not about {each}"
    );
    assert!(often > 5 * kilobyte * sent as u64 / 1_024, "{often}");
    let limit = version.system_limits.max_expanded_definitions_size;
    let limit = u64::from(limit.unwrap()) / 1_024 * kilobyte;
    assert!(most <= limit && most > limit * 8 / 10, "{most}");
}

/// How much has to be loaded for a contract with this ID.
fn kilobytes_of(p: &Platform, id: u8) -> u64 {
    contract_of(p, [id; 32]).loaded_kilobytes()
}

fn contract_of(p: &Platform, id: [u8; 32]) -> Arc<DataContractFetchInfo> {
    let version = PlatformVersion::latest();
    let contract = p
        .drive
        .get_contract_with_fetch_info(id, true, None, version);
    contract.unwrap().unwrap()
}

/// What a contract counts that a transition needs, and no other beside it.
fn loads_of(p: &Platform, id: u8) -> u64 {
    let costs = PlatformVersion::latest().consensus.ordering.unwrap().costs;
    let load = load_of(&contract_of(p, [id; 32]), &costs);
    load + 2 * load.saturating_sub(costs.contracts_kept.into())
}

/// The writer of a document can name the contracts itself.
#[tokio::test]
async fn should_order_first_only_a_document_whose_writer_can_pay_for_all_it_names() {
    const COUNT: u8 = 1;
    let mut p = platform();
    p.core_rpc
        .expect_get_best_chain_lock()
        .returning(|| Ok(chain_lock(2)));
    let author = sender(&mut p, 45, dash_to_credits!(10.0));
    let insert = |id: u8, mut content: serde_json::Value| {
        content["config"] = json!({ "$formatVersion": "2", "keepsHistory": id >= 100 });
        content["$formatVersion"] = "1".into();
        content["id"] = json!(Identifier::from([id; 32]));
        content["ownerId"] = json!(author.identity.id());
        content["version"] = 1.into();
        let contract = DataContract::from_json(content, false, VERSION).unwrap();
        p.drive
            .insert_contract(&contract, BlockInfo::default(), true, None, VERSION)
            .unwrap();
        contract
    };
    let mut references = serde_json::Map::new();
    let mut named = BTreeMap::new();
    for number in 0..COUNT {
        let large = insert(100 + number, one_definition_in_many_places(2));
        let reference = json!({
            "type": "array",
            "byteArray": true,
            "minItems": 32,
            "maxItems": 32,
            "contentMediaType": "application/x.dash.dpp.identifier",
            "position": number,
            "refersTo": { "type": "contract" },
        });
        references.insert(format!("contract{number}"), reference);
        named.insert(
            format!("contract{number}"),
            Value::Identifier(large.id().to_buffer()),
        );
    }
    let note = json!({
        "type": "object",
        "properties": references,
        "additionalProperties": false,
    });
    let notes = insert(1, json!({ "documentSchemas": { "note": note } }));
    let document_type = notes.document_type_for_name("note").unwrap();
    let create = async |who: &Sender| {
        let entropy = [7; 32];
        let mut document: Document = DocumentV0 {
            owner_id: who.identity.id(),
            properties: named.clone(),
            ..Default::default()
        }
        .into();
        document
            .set_id_for_creation(document_type, &entropy, 1, VERSION)
            .unwrap();
        let create = BatchTransition::new_document_creation_transition_from_document(
            document,
            document_type,
            entropy,
            &who.critical_key,
            1,
            0,
            None,
            &who.signer,
            VERSION,
            None,
        );
        create.await.unwrap().serialize_to_bytes().unwrap()
    };
    let one = create(&author).await;
    let (asked, cost) = (asked(&p, &one), cost(&p, &one));
    assert!(cost > asked);
    let costs = PlatformVersion::latest().consensus.ordering.unwrap().costs;
    let loaded = u64::from(COUNT) * u64::from(costs.reference + costs.contract_loaded);
    let kilobytes = u64::from(COUNT) * loads_of(&p, 100);
    let read = run_cost(&p, &one).read + u64::from(costs.batch_member);
    assert!(
        (loaded + kilobytes..loaded + kilobytes + 1_000).contains(&read),
        "{read}"
    );
    assert!(read < cost_limit() * 3 / 4, "{read}, of that {kilobytes}");
    for (seed, balance, priority) in [(60, asked, i64::MIN), (75, cost, 0)] {
        let who = sender(&mut p, seed, balance);
        let one = create(&who).await;
        assert_eq!(check_transaction(&p, &one, false), (0, priority));
        assert_eq!(order_and_run(&p, &[one], 0), (1, 0), "{priority}");
    }
}
