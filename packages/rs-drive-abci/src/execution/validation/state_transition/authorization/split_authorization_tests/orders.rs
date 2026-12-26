//! Orders of blocks: what goes into one, whether to vote for it, and the block that comes of it.

use super::proposals::{finalize, prepare, process_at, ready};
use super::*;
use crate::abci::app::ConsensusAbciApplication;
use crate::execution::engine::order_rules::tests::{
    checked, order_and_run, pick, pick_priced, picks,
};
use crate::execution::engine::order_rules::{
    BlockOrder, EarlierOrders, OpenTransaction, OrderChoice,
};
use crate::execution::validation::state_transition::processor::v1::tests::Sender;
use crate::platform_types::block_proposal::{NextTransaction, OrderedRun, OrderedRunEnd};
use crate::platform_types::platform_state::PlatformStateV0Methods;
use dpp::address_funds::{AddressFundsFeeStrategyStep, AddressWitness, PlatformAddress};
use dpp::dashcore::hashes::Hash;
use dpp::dashcore::{BlockHash, ChainLock, Network, OutPoint, PrivateKey, Txid};
use dpp::fee::Credits;
use dpp::identity::accessors::IdentitySettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::prelude::{AssetLockProof, IdentityNonce};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::address_funding_from_asset_lock_transition::v0::AddressFundingFromAssetLockTransitionV0;
use dpp::state_transition::address_funding_from_asset_lock_transition::AddressFundingFromAssetLockTransition;
use dpp::state_transition::data_contract_create_transition::methods::DataContractCreateTransitionMethodsV0;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::state_transition::identity_topup_transition::methods::IdentityTopUpTransitionMethodsV0;
use dpp::state_transition::identity_topup_transition::v0::IdentityTopUpTransitionV0;
use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
use dpp::state_transition::identity_update_transition::methods::IdentityUpdateTransitionMethodsV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::state_transition::masternode_vote_transition::v0::MasternodeVoteTransitionV0;
use dpp::state_transition::masternode_vote_transition::MasternodeVoteTransition;
use dpp::tests::fixtures::{get_dashpay_contract_fixture, instant_asset_lock_proof_fixture};
use dpp::voting::vote_choices::resource_vote_choice::ResourceVoteChoice;
use dpp::voting::vote_polls::contested_document_resource_vote_poll::ContestedDocumentResourceVotePoll;
use dpp::voting::vote_polls::VotePoll;
use dpp::voting::votes::resource_vote::v0::ResourceVoteV0;
use dpp::voting::votes::resource_vote::ResourceVote;
use dpp::voting::votes::Vote;
use rand::rngs::StdRng;
use rand::SeedableRng;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tenderdash_abci::proto::abci::response_process_proposal::ProposalStatus;
use tenderdash_abci::proto::abci::tx_record::TxAction;
use tenderdash_abci::proto::abci::{
    RequestExtendVote, RequestProcessProposal, ResponsePrepareProposal,
};
use tenderdash_abci::Application;

type App<'a> = ConsensusAbciApplication<'a, MockCoreRPCLike>;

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

/// What the last blocks left out in the name of a signer. Nobody has checked these signatures: a
/// proposer can put anything into its order.
async fn forged(owner: &Sender) -> Vec<Vec<u8>> {
    let mut left_out = Vec::new();
    for nonce in 5..9 {
        let mut one = payment(owner, Identifier::from([7; 32]), 1_000_000, nonce).await;
        let last = one.transaction.len() - 1;
        one.transaction[last] ^= 1;
        left_out.push(one.transaction);
    }
    left_out
}

#[tokio::test]
async fn should_take_some_of_a_signer_with_credits_whatever_was_left_out_in_its_name() {
    let mut p = platform();
    let rich = sender(&mut p, 45, dash_to_credits!(5.0));
    let to = sender(&mut p, 60, dash_to_credits!(1.0)).identity.id();
    p.core_rpc
        .expect_get_best_chain_lock()
        .returning(|| Ok(chain_lock(2)));
    let mut offered = Vec::new();
    for nonce in 1..=10 {
        offered.push(payment(&rich, to, 1_000_000, nonce).await.transaction);
    }
    assert_eq!(picks(&p, &offered, &[], &[]), [true; 10]);
    let left_out = forged(&rich).await;
    let taken = |offered, open| {
        let picks = picks(&p, offered, open, &left_out).into_iter();
        picks.filter(|is_taken| *is_taken).count()
    };
    assert_eq!(taken(&offered, &[]), 8);
    assert_eq!(taken(&offered[3..], &offered[..3]), 5);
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
        left_out.extend(forged(&rich).await);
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
async fn should_take_one_at_a_time_of_a_signer_who_could_not_pay_for_all() {
    let mut p = platform();
    let to = sender(&mut p, 60, dash_to_credits!(1.0)).identity.id();
    p.core_rpc
        .expect_get_best_chain_lock()
        .returning(|| Ok(chain_lock(2)));
    let mut orders = Vec::new();
    for (seed, balance) in [(45, 2_500_000), (75, 100_000_000)] {
        let sender = sender(&mut p, seed, balance);
        let mut raw = Vec::new();
        for nonce in 1..7 {
            raw.push(payment(&sender, to, 100_000, nonce).await);
        }
        orders.push(process_at(&raw, VERSION));
    }
    let [poor, richer] = orders.as_slice() else {
        unreachable!()
    };
    let one = [true, false, false, false, false, false];
    let waiting = &poor.txs;
    assert_eq!(picks(&p, waiting, &[], &[]), one, "it could store no more");
    let waiting = &richer.txs;
    assert_eq!(picks(&p, waiting, &[], &[]), [true; 6]);
    assert_eq!(picks(&p, waiting, &[], &waiting[2..]), one, "with care");

    ready(&mut p, VERSION);
    let app = ConsensusAbciApplication::new(&p.platform);
    let built = complete(&app, poor, &NOTHING, &go_on).unwrap();
    assert!(kept(&built).len() < 3, "it can pay for {:?}", kept(&built));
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
    let id = poll.unique_id(version).unwrap();
    let paid = p
        .drive
        .add_prefunded_specialized_balance(id, dash_to_credits!(1.0), None, version);
    paid.unwrap();
    let left_out: Vec<_> = (1..6).map(|nonce| vote(1, nonce, &poll)).collect();
    let offered = [vote(2, 1, &poll), vote(3, 1, &poll), vote(3, 2, &poll)];
    let picks = picks(&p, &offered, &[], &left_out);
    assert_eq!(picks, [true, true, false]);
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

#[tokio::test]
async fn should_order_no_more_of_a_signer_than_it_can_pay_for_by_the_estimates() {
    let mut p = platform();
    let credits = dash_to_credits!(0.01);
    let owner = sender(&mut p, 45, credits);
    let to = sender(&mut p, 60, dash_to_credits!(1.0)).identity.id();
    p.core_rpc
        .expect_get_best_chain_lock()
        .returning(|| Ok(chain_lock(2)));
    let mut raw = Vec::new();
    for nonce in 1..=5 {
        raw.push(payment(&owner, to, 100_000, nonce).await);
    }
    let raw = bytes(raw);
    let taken = |estimate: Credits, open: &[Vec<u8>], waiting: &[Vec<u8>]| {
        let open = open.iter().map(|one| OpenTransaction {
            transaction: one.clone(),
            estimate,
        });
        let waiting = waiting.iter().map(|one| (one.clone(), estimate));
        let earlier = EarlierOrders {
            open: &open.collect::<Vec<_>>(),
            left_out: &[],
        };
        let picked = pick_priced(&p, 1, &waiting.collect::<Vec<_>>(), earlier);
        let choices = picked.choices.into_iter();
        choices.filter(|one| *one == OrderChoice::Taken).count()
    };
    assert_eq!(taken(0, &[], &raw), 5);
    assert_eq!(taken(credits / 3, &[], &raw), 2);
    assert_eq!(taken(credits / 3, &raw[..1], &raw[1..]), 1);
    assert_eq!(taken(credits / 3, &raw[..2], &raw[2..]), 0);
    // `check_tx` found that it can pay for one.
    assert_eq!(taken(credits, &[], &raw), 1);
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
async fn should_blame_nobody_for_what_was_left_out_long_ago() {
    let mut p = platform();
    let owner = sender(&mut p, 45, dash_to_credits!(0.01));
    let to = sender(&mut p, 60, dash_to_credits!(1.0)).identity.id();
    let other = sender(&mut p, 75, dash_to_credits!(1.0));
    p.core_rpc
        .expect_get_best_chain_lock()
        .returning(|| Ok(chain_lock(2)));
    let mut raw = Vec::new();
    for nonce in 1..=5 {
        raw.push(payment(&owner, to, 100_000, nonce).await);
    }
    let raw = bytes(raw);
    let later = bytes(vec![payment(&other, to, 100_000, 1).await]).remove(0);
    let taken = |left_out: &[Vec<u8>]| picks(&p, &raw, &[], left_out);
    let one = [true, false, false, false, false];
    assert_eq!(
        taken(&[raw.clone(), vec![later.clone(); 251]].concat()),
        one
    );
    assert_eq!(
        taken(&[raw.clone(), vec![later.clone(); 256]].concat()),
        [true; 5]
    );
}

#[tokio::test]
async fn should_not_let_payments_pass_to_an_identity_that_does_not_exist() {
    let mut p = platform();
    let owner = sender(&mut p, 45, dash_to_credits!(1.0));
    let friend = sender(&mut p, 60, dash_to_credits!(1.0)).identity.id();
    let nobody = Identifier::from([77; 32]);
    for (to, count) in [(friend, 1), (nobody, 0)] {
        let raw = bytes(vec![payment(&owner, to, 1_000_000, 1).await]);
        assert_eq!(checked(&p, &raw).len(), count);
    }
}

/// The identity pays what the locked coins do not cover, and has credits for one.
#[tokio::test]
async fn should_order_few_top_ups_that_the_locked_coins_do_not_pay_for() {
    for (increase, most) in [(0, 60), (10_000, 30)] {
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
            let top_up = IdentityTopUpTransition::try_from_identity_with_private_key(
                &owner,
                instant_asset_lock_proof_fixture(Some(key), Some(70_000)),
                secret.as_slice(),
                increase,
                version,
                None,
            );
            offered.push(top_up.unwrap().serialize_to_bytes().unwrap());
        }
        let (taken, _) = order_and_run(&p, &offered, 0);
        assert!((most / 4..=most).contains(&taken), "{taken}");
        assert!(increase > 0 || taken == most);
    }
}
