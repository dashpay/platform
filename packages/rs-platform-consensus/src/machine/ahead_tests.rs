//! The state machine alone, where validators order blocks ahead.

use std::collections::BTreeSet;
use std::sync::Arc;

use super::execution::validation_key;
use super::witnesses::Sidecar;
use super::*;
use crate::crypto::sha256;
use crate::machine::completion::{Order, RunResult, Task};
use crate::proto::abci::*;
use crate::proto::types as pb;
use crate::proto::version::Consensus;
use crate::{
    Block, BlockSeed, ConsensusParams, PartSet, Proposal, SignatureScheme, Validator, ValidatorSet,
    Vote,
};

struct Yes;
impl SignatureScheme for Yes {
    fn verify(&self, _: &[u8], _: &[u8; 32], _: &[u8]) -> bool {
        true
    }
    fn recover_signature(&self, _: &[([u8; 32], [u8; 96])]) -> Result<[u8; 96], ConsensusError> {
        Ok([1; 96])
    }
    fn recover_public_key(&self, _: &[([u8; 32], [u8; 48])]) -> Result<[u8; 48], ConsensusError> {
        Ok([9; 48])
    }
}

/// Takes no signature.
struct No;
impl SignatureScheme for No {
    fn verify(&self, _: &[u8], _: &[u8; 32], _: &[u8]) -> bool {
        false
    }
    fn recover_signature(
        &self,
        shares: &[([u8; 32], [u8; 96])],
    ) -> Result<[u8; 96], ConsensusError> {
        Yes.recover_signature(shares)
    }
    fn recover_public_key(
        &self,
        shares: &[([u8; 32], [u8; 48])],
    ) -> Result<[u8; 48], ConsensusError> {
        Yes.recover_public_key(shares)
    }
}

struct Outside(Time, Option<Arc<Order>>);
impl Env for Outside {
    fn now(&mut self) -> Result<Time, Halt> {
        Ok(self.0)
    }
    fn log(&mut self, _: &Input) -> Result<(), Halt> {
        Ok(())
    }
    fn flush(&mut self) -> Result<(), Halt> {
        Ok(())
    }
    fn sign(&mut self, _: SignRequest<'_>, _: i64) -> Result<Option<Signatures>, Halt> {
        Ok(Some(Signatures {
            signature: vec![1; 96],
            extensions: Vec::new(),
        }))
    }
    fn pending_evidence(&mut self, _: i64) -> Result<(Vec<pb::DuplicateVoteEvidence>, i64), Halt> {
        Ok((Vec::new(), 0))
    }
    /// It knows no keys that evidence could be checked with.
    fn check_evidence(&mut self, evidence: &[pb::DuplicateVoteEvidence]) -> Result<bool, Halt> {
        let is_allowed = evidence.iter().all(|one| one.total_voting_power >= 0);
        assert!(is_allowed, "nobody has to look at it");
        Ok(evidence.is_empty())
    }
    fn transactions(&mut self, _: i64, _: i64, _: i64) -> Result<Vec<Witnessed>, Halt> {
        Ok(Vec::new())
    }
    fn remove_transaction(&mut self, _: &[u8]) -> Result<(), Halt> {
        Ok(())
    }
    fn prepare_proposal(
        &mut self,
        _: RequestPrepareProposal,
    ) -> Result<ResponsePrepareProposal, Halt> {
        Ok(ResponsePrepareProposal {
            app_hash: vec![7; 32],
            app_version: 1,
            ..Default::default()
        })
    }
    fn completed_commit(&mut self, _: i64) -> Result<Option<Commit>, Halt> {
        Ok(None)
    }
    fn process_proposal(
        &mut self,
        _: RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, Halt> {
        unimplemented!()
    }
    fn extend_vote(&mut self, _: RequestExtendVote) -> Result<ResponseExtendVote, Halt> {
        unimplemented!()
    }
    fn verify_vote_extension(
        &mut self,
        _: RequestVerifyVoteExtension,
    ) -> Result<ResponseVerifyVoteExtension, Halt> {
        unimplemented!()
    }
    fn save_block(
        &mut self,
        _: &Block,
        _: &PartSet,
        _: &Commit,
        _: Option<&PartSet>,
    ) -> Result<(), Halt> {
        unimplemented!()
    }
    fn end_height(&mut self, _: i64, _: &ResponseProcessProposal) -> Result<(), Halt> {
        unimplemented!()
    }
    fn finalize_block(&mut self, _: RequestFinalizeBlock) -> Result<ResponseFinalizeBlock, Halt> {
        unimplemented!()
    }
    fn order(&mut self, _: i64) -> Result<Arc<Order>, Halt> {
        self.1.clone().ok_or_else(|| halt("none"))
    }
    /// It would have no order at all.
    fn check_order(&mut self, _: RequestProcessProposal) -> Result<bool, Halt> {
        Ok(false)
    }
    fn decided(&mut self, _: Decided<'_>) -> Result<(), Halt> {
        unimplemented!()
    }
}

fn params(ordered_from: i64) -> ConsensusParams {
    ConsensusParams {
        block_max_bytes: 2_097_152,
        block_max_gas: -1,
        max_witness_bytes: 1 << 20,
        witness_retention: 20,
        voting_power_threshold: Some(300),
        consensus_version: 5,
        message_delay: SECOND,
        precision: SECOND,
        propose: SECOND,
        propose_delta: SECOND,
        vote: SECOND,
        vote_delta: SECOND,
        proposer_heartbeat: SECOND,
        proposer_silence: 5 * SECOND,
        ordered_from,
        block_interval: 450 * MILLISECOND,
        ..Default::default()
    }
}

fn machine(chain_id: &str, idle: i64) -> Machine {
    let member = |index: u8| Validator {
        pro_tx_hash: [index; 32],
        public_key: Some(vec![index; 48]),
        voting_power: 100,
        node_address: String::new(),
        only_votes: false,
    };
    let validators = ValidatorSet {
        validators: (1..=4).map(member).collect(),
        threshold_public_key: vec![9; 48],
        quorum_hash: [3; 32],
        quorum_type: 100,
        voting_power_threshold: 300,
        has_public_keys: true,
    };
    let chain = ChainState {
        chain_id: chain_id.to_string(),
        initial_height: 1,
        last_height: 9,
        last_block_id: BlockId {
            hash: vec![1; 32],
            part_set_header: PartSetHeader {
                total: 1,
                hash: vec![1; 32],
            },
            state_id: vec![1; 32],
        },
        last_block_time: Time(1_000 * SECOND as i128).into(),
        last_core_chain_locked_height: 1,
        last_validators: validators.clone(),
        validators,
        params: params(5),
        last_app_version: 1,
        last_app_hash: vec![5; 32],
        last_results_hash: Vec::new(),
        previous: None,
        is_seed_due: false,
    };
    let config = Config {
        create_empty_blocks: true,
        create_empty_blocks_interval: idle,
        proposed_app_version: 1,
        times_repeated_blocks: false,
    };
    Machine::new(
        config,
        Some([1; 32]),
        Arc::new(Yes),
        Arc::new(chain),
        Some(Arc::new(Commit::empty())),
        Beginning::fresh(Time(1_001 * SECOND as i128)),
    )
    .expect("a machine")
}

fn block(witnessed: bool) -> (Block, PartSet, Option<Sidecar>) {
    let witness = vec![4; 10];
    let transaction = match witnessed {
        // an envelope: marker, version, hash of the witness
        true => [&[0xff, 1][..], &sha256(&witness)].concat(),
        false => b"plain".to_vec(),
    };
    let parts = PartSet::from_bytes(b"a block");
    let sidecar = PartSet::from_bytes(b"its witnesses");
    let block = Block {
        header: pb::Header {
            height: 10,
            time: Some(Time(1_002 * SECOND as i128).into()),
            ..Default::default()
        },
        transactions: vec![transaction],
        core_chain_lock: None,
        last_commit: Commit::empty(),
        evidence: Vec::new(),
        evidence_size: 0,
        witnesses: witnessed.then(|| sidecar.header().clone()),
        last_block_seed: None,
        completed_commit: None,
        id: BlockId {
            hash: vec![6; 32],
            part_set_header: parts.header().clone(),
            state_id: vec![8; 32],
        },
        last_block_id: BlockId::default(),
    };
    let sidecar = witnessed.then(|| Sidecar {
        header: Some(sidecar.header().clone()),
        parts: Some(Arc::new(sidecar)),
        verdict: Some(true),
        from_block: true,
    });
    (block, parts, sidecar)
}

/// Three of four members prevote for a block in round 0.
fn prevote(machine: &mut Machine, block_id: &BlockId) {
    let chain = machine.chain.clone();
    for index in 1..=3u8 {
        let vote = Arc::new(Vote {
            vote_type: VoteType::Prevote,
            height: 10,
            round: 0,
            block_id: block_id.clone(),
            pro_tx_hash: [index; 32],
            index: i32::from(index) - 1,
            signature: vec![1; 96],
            extensions: Vec::new(),
        });
        let electorate = Electorate {
            bls: &Yes,
            chain_id: &chain.chain_id,
            validators: &chain.validators,
        };
        assert_eq!(machine.votes.add(electorate, &vote, true), Ok(true));
    }
}

/// A node in round 1 fetched the block with the prevotes of round 0.
fn takes_up(witnessed: bool) -> bool {
    let mut machine = machine("chain", 0);
    let (block, parts, sidecar) = block(witnessed);
    prevote(&mut machine, &block.id);
    machine.state.round = 1;
    machine.state.step = Step::Precommit;
    machine.state.proposal_block = Some(Arc::new(block));
    machine.state.proposal_parts = Some(Arc::new(parts));
    machine.state.witnesses = sidecar;
    machine
        .follow_other_rounds(&mut Outside(Time::default(), None))
        .expect("no halt");
    machine.state.valid.is_some()
}

#[test]
fn should_take_up_a_fetched_block_with_prevotes_of_an_earlier_round() {
    assert!(takes_up(false));
    assert!(takes_up(true), "a block with witnesses");
}

#[test]
fn should_validate_an_order_with_another_completed_commit_anew() {
    let (one, _, _) = block(false);
    let other = Block {
        completed_commit: Some(Commit {
            height: 8,
            ..Commit::empty()
        }),
        ..one.clone()
    };
    assert_ne!(validation_key(&one), validation_key(&other));
}

fn completing() -> (Machine, Outside) {
    let machine = machine("chain", 0);
    let (order, _, _) = block(false);
    let order = Order {
        block: Arc::new(Block {
            header: pb::Header {
                proposer_pro_tx_hash: vec![2; 32],
                version: Some(Consensus { block: 14, app: 1 }),
                ..order.header.clone()
            },
            ..order
        }),
        witnesses: Vec::new(),
    };
    (
        machine,
        Outside(Time(1_003 * SECOND as i128), Some(Arc::new(order))),
    )
}

fn runs(outputs: &[Output]) -> Vec<Run> {
    outputs
        .iter()
        .filter_map(|output| match output {
            Output::Run(run) => Some(run.clone()),
            _ => None,
        })
        .collect()
}

/// Ends the run with a failure and gives the pause before the next one.
fn pause_after_failure(machine: &mut Machine, env: &mut Outside, run: &Run) -> Run {
    let input = Input::Ran {
        height: 10,
        number: run.number,
        result: RunResult::Failed { at: Some(0) },
    };
    let next = runs(&machine.step(input, env).unwrap()).pop();
    next.expect("the next run")
}

#[test]
fn should_pause_before_a_build_that_failed_starts_over() {
    let (mut machine, mut env) = completing();
    machine.step(Input::FirstRound, &mut env).unwrap();
    let ready = Input::Ready {
        height: 10,
        is_careful: false,
    };
    let mut run = runs(&machine.step(ready, &mut env).unwrap()).remove(0);
    assert_eq!(run.pause, 0);
    let mut last = 0;
    for _ in 0..10 {
        run = pause_after_failure(&mut machine, &mut env, &run);
        assert!(matches!(run.task, Task::Build { ref without, .. } if without.is_empty()));
        assert!(run.pause > 0 && run.pause >= last);
        last = run.pause;
    }
    assert_eq!(last, SECOND);
}

#[test]
fn should_not_make_a_block_of_another_version_than_its_order() {
    let (mut machine, mut env) = completing();
    machine.step(Input::FirstRound, &mut env).unwrap();
    let ready = Input::Ready {
        height: 10,
        is_careful: false,
    };
    let run = runs(&machine.step(ready, &mut env).unwrap()).remove(0);
    let built = Input::Ran {
        height: 10,
        number: run.number,
        result: RunResult::Built {
            response: Box::new(ResponsePrepareProposal {
                app_version: 77,
                ..Default::default()
            }),
            is_cut: false,
        },
    };
    let next = runs(&machine.step(built, &mut env).expect("no halt")).remove(0);
    assert!(next.pause > 0);
}

#[test]
fn should_become_careful_after_the_start_of_the_height() {
    let (mut machine, mut env) = completing();
    let ready = |is_careful| Input::Ready {
        height: 10,
        is_careful,
    };
    // What the log holds, then the restart, and the node knows now of two deaths.
    machine.step(Input::FirstRound, &mut env).unwrap();
    machine.step(ready(false), &mut env).unwrap();
    let mut started = runs(&machine.step(Input::Restarted, &mut env).unwrap());
    started.extend(runs(&machine.step(ready(true), &mut env).unwrap()));
    let last = started.pop().expect("a run");
    let Task::Build { without, .. } = last.task else {
        panic!("no build")
    };
    assert_eq!(
        without,
        BTreeSet::from([0]),
        "it runs the deadly transaction again"
    );
}

#[test]
fn should_wait_for_transactions_before_the_next_order() {
    let mut machine = machine("chain/orders", 180 * SECOND);
    let mut env = Outside(Time(1_003 * SECOND as i128), None);
    machine.step(Input::FirstRound, &mut env).unwrap();
    assert_eq!(machine.state.step, Step::NewRound);
    let ready = Input::Ready {
        height: 10,
        is_careful: false,
    };
    machine.step(ready, &mut env).unwrap();
    assert_eq!(
        machine.state.step,
        Step::NewRound,
        "it went on without any transaction"
    );
}

/// What proposes a block in round 1.
fn proposal(block: &Block, pol_round: i32) -> Proposal {
    Proposal {
        height: 10,
        round: 1,
        pol_round,
        block_id: block.id.clone(),
        witnesses: None,
        timestamp: block.time(),
        signature: Vec::new(),
        core_chain_locked_height: 1,
        core_chain_lock_update: None,
    }
}

#[test]
fn should_judge_orders_and_evidence_only_until_a_quorum_took_them() {
    let mut env = Outside(Time(1_003 * SECOND as i128), None);
    let mut takes = |chain_id: &str, pol_round: i32, has_evidence: bool| {
        let evidence = has_evidence.then(Default::default);
        let order = Arc::new(Block {
            evidence: evidence.into_iter().collect(),
            ..block(false).0
        });
        let mut machine = machine(chain_id, 180 * SECOND);
        if machine.is_ordering() {
            let ready = Input::Ready {
                height: 10,
                is_careful: false,
            };
            machine.step(ready, &mut env).unwrap();
        }
        prevote(&mut machine, &order.id);
        machine.state.round = 1;
        machine.state.proposal_block = Some(order.clone());
        machine.state.proposal = Some(proposal(&order, pol_round));
        machine.check_order(&mut env).expect("no halt")
    };
    assert!(!takes("chain/orders", -1, false));
    assert!(takes("chain/orders", 0, true), "a quorum took it");
    assert!(takes("chain", -1, true), "it was judged with its order");
    // A block that is not ordered ahead.
    let serial = |chain_id| {
        let mut machine = machine(chain_id, 180 * SECOND);
        Arc::make_mut(&mut machine.chain).params.ordered_from = 0;
        machine
    };
    for (has_evidence, expected) in [(false, true), (true, false)] {
        let evidence = has_evidence.then(Default::default);
        let block = Arc::new(Block {
            evidence: evidence.into_iter().collect(),
            ..block(false).0
        });
        let mut machine = serial("chain");
        machine.state.proposal = Some(proposal(&block, -1));
        machine.state.proposal_block = Some(block);
        assert_eq!(machine.check_order(&mut env), Ok(expected));
    }
}

#[test]
fn should_pause_before_an_empty_build_that_failed_starts_over() {
    let (mut machine, mut env) = completing();
    machine.step(Input::FirstRound, &mut env).unwrap();
    let ready = Input::Ready {
        height: 10,
        is_careful: true,
    };
    let run = runs(&machine.step(ready, &mut env).unwrap()).remove(0);
    assert_eq!(run.pause, 0);
    assert!(matches!(run.task, Task::Build { ref without, .. } if without.len() == 1));
    let next = pause_after_failure(&mut machine, &mut env, &run);
    assert!(next.pause > 0);
}

#[test]
fn should_order_transactions_that_came_before_the_height_could_begin() {
    let mut machine = machine("chain/orders", 180 * SECOND);
    let mut env = Outside(Time(1_003 * SECOND as i128), None);
    machine.step(Input::Start, &mut env).unwrap();
    machine
        .step(Input::TransactionsAvailable, &mut env)
        .unwrap();
    let timeout = machine.timeout().expect("a timer");
    assert_eq!(timeout.step, Step::NewRound);
    machine.step(Input::Timeout(timeout), &mut env).unwrap();
    let ready = Input::Ready {
        height: 10,
        is_careful: false,
    };
    machine.step(ready, &mut env).unwrap();
    assert!(
        machine.state.step >= Step::Propose,
        "nobody announces them again"
    );
}

/// A node in round 1 that built the whole order and started over. The build has to run again.
fn started_over_with_a_build() -> (Machine, Outside, BlockId) {
    let (mut machine, mut env) = completing();
    machine.step(Input::FirstRound, &mut env).unwrap();
    let ready = Input::Ready {
        height: 10,
        is_careful: false,
    };
    let run = runs(&machine.step(ready, &mut env).unwrap()).remove(0);
    machine.state.round = 1;
    machine.state.step = Step::Prevote;
    let built = Input::Ran {
        height: 10,
        number: run.number,
        result: RunResult::Built {
            response: Box::new(ResponsePrepareProposal {
                app_hash: vec![7; 32],
                app_version: 1,
                tx_records: vec![TxRecord {
                    action: tx_record::TxAction::Unmodified.into(),
                    tx: b"plain".to_vec(),
                    ..Default::default()
                }],
                tx_results: vec![ExecTxResult::default()],
                ..Default::default()
            }),
            is_cut: false,
        },
    };
    assert!(runs(&machine.step(built, &mut env).unwrap()).is_empty());
    let again = runs(&machine.step(Input::Restarted, &mut env).unwrap()).remove(0);
    let Task::Check(build) = again.task else {
        panic!("it builds another block");
    };
    let id = BlockId {
        hash: build.hash.clone(),
        ..Default::default()
    };
    (machine, env, id)
}

#[test]
fn should_run_the_proposal_of_the_round_before_an_own_build() {
    let (mut machine, mut env, own) = started_over_with_a_build();
    let (other, parts, _) = block(false);
    let order = env.1.as_ref().expect("an order");
    let other = Block {
        header: order.block.header.clone(),
        transactions: Vec::new(),
        ..other
    };
    assert_ne!(other.id.hash, own.hash);
    machine.state.proposal = Some(proposal(&other, -1));
    machine.state.proposal_parts = Some(Arc::new(parts));
    machine.state.proposal_block = Some(Arc::new(other.clone()));
    let next = runs(&machine.step(Input::Restarted, &mut env).unwrap()).remove(0);
    let Task::Check(checked) = next.task else {
        panic!("it builds another block");
    };
    assert_eq!(checked.hash, other.id.hash, "the round is over before that");
}

#[test]
fn should_not_run_an_own_build_again_that_may_kill_the_node() {
    let (mut machine, mut env, _) = started_over_with_a_build();
    let ready = Input::Ready {
        height: 10,
        is_careful: true,
    };
    let run = runs(&machine.step(ready, &mut env).unwrap()).pop();
    let Some(Task::Build { without, .. }) = run.map(|run| run.task) else {
        panic!("it runs the deadly transaction again");
    };
    assert_eq!(without, BTreeSet::from([0]));
}

#[test]
fn should_hurry_a_build_again_that_the_process_forgot() {
    let (mut machine, mut env) = completing();
    machine.step(Input::FirstRound, &mut env).unwrap();
    let ready = Input::Ready {
        height: 10,
        is_careful: false,
    };
    machine.step(ready, &mut env).unwrap();
    // Its turn in a later round comes while it still builds.
    machine.state.step = Step::Propose;
    machine.state.round = 1;
    while !machine.is_round_proposer() {
        machine.state.round += 1;
    }
    let hurries = |outputs: &[Output]| {
        let hurries = outputs.iter();
        hurries
            .filter(|output| matches!(output, Output::HurryRun { .. }))
            .count()
    };
    let nothing = Input::Ran {
        height: 10,
        number: 0,
        result: RunResult::Checked,
    };
    assert_eq!(hurries(&machine.step(nothing, &mut env).unwrap()), 1);
    let again = machine.restart_timers().unwrap();
    assert_eq!((runs(&again).len(), hurries(&again)), (1, 1));
}

#[test]
fn should_keep_the_key_and_address_of_a_member_that_left_the_masternode_list() {
    let mut set = machine("chain", 0).chain.validators.clone();
    set.validators[1].node_address = "tcp://10.0.0.2:26656".to_string();
    let mut update = set.to_update();
    update.validator_updates[1].pub_key = None;
    update.validator_updates[1].node_address = String::new();
    update.validator_updates[2].node_address = "tcp://10.0.0.3:26656".to_string();
    let params = ConsensusParams {
        pub_key_types: vec!["bls12381".to_string()],
        ..params(5)
    };
    let next = set.update(&Yes, Some(&update), &params).expect("a set");
    set.validators[2].node_address = "tcp://10.0.0.3:26656".to_string();
    assert_eq!(next.validators, set.validators);
}

#[test]
fn should_go_on_after_prevotes_for_a_block_that_it_refuses() {
    let mut machine = machine("chain/orders", 180 * SECOND);
    let mut env = Outside(Time(1_003 * SECOND as i128), None);
    let ready = Input::Ready {
        height: 10,
        is_careful: false,
    };
    machine.step(ready, &mut env).unwrap();
    let (block, parts, _) = block(false);
    prevote(&mut machine, &block.id);
    machine.state.step = Step::Prevote;
    machine.state.proposal = Some(Proposal {
        round: 0,
        ..proposal(&block, -1)
    });
    machine.state.proposal_block = Some(Arc::new(block));
    machine.state.proposal_parts = Some(Arc::new(parts));
    assert_eq!(machine.enter_precommit(&mut env, 10, 0), Ok(()));
    assert_eq!(machine.state.step, Step::Precommit);
    assert!(
        machine.state.locked.is_none(),
        "it is no block of this chain"
    );
}

/// An order keeps its time when it is proposed again, and nobody asks how long ago that was. It still has
/// to keep its distance from the last one.
#[test]
fn should_take_an_order_again_whatever_its_age_but_no_sooner_after_the_last() {
    let judge = |pol_round: i32, after_the_last: i64, age: i64| {
        let mut machine = machine("chain/orders", 180 * SECOND);
        let ready = Input::Ready {
            height: 10,
            is_careful: false,
        };
        let mut env = Outside(Time(1_003 * SECOND as i128), None);
        machine.step(ready, &mut env).unwrap();
        let last = Time::from(machine.chain.last_block_time);
        let (mut order, _, _) = block(false);
        order.header.core_chain_locked_height = 1;
        let proposer = machine.chain.proposer(1).unwrap();
        order.header.proposer_pro_tx_hash = proposer.to_vec();
        order.header.time = Some(last.plus(after_the_last).into());
        prevote(&mut machine, &order.id);
        machine.state.round = 1;
        machine.state.proposal = Some(proposal(&order, pol_round));
        machine.state.proposal_receive_time = order.time().plus(age);
        machine.state.proposal_block = Some(Arc::new(order));
        machine.check_proposal().map_err(|error| error.to_string())
    };
    let floor = machine("chain/orders", 0).chain.params.block_interval;
    assert!(floor > 0);
    assert_eq!(judge(-1, floor, 0), Ok(()));
    for age in [0, 60 * SECOND, 3 * 3600 * SECOND] {
        assert_eq!(judge(0, floor, age), Ok(()), "{age}");
        let too_soon = judge(0, floor - MILLISECOND, age).expect_err("it comes too soon");
        assert!(too_soon.contains("too soon"), "{too_soon}");
    }
    let too_old = judge(-1, floor, 60 * SECOND).expect_err("nobody took it before");
    assert!(too_old.contains("not timely"), "{too_old}");
}

/// A block that may follow on the last one.
fn next_block(chain: &ChainState, nanos: i128) -> Block {
    let (block, _, _) = block(false);
    Block {
        header: pb::Header {
            chain_id: chain.chain_id.clone(),
            time: Some(Time(1_002 * SECOND as i128 + nanos).into()),
            consensus_hash: chain.params.hash().to_vec(),
            validators_hash: chain.validators.hash().to_vec(),
            proposer_pro_tx_hash: vec![2; 32],
            core_chain_locked_height: 1,
            ..block.header.clone()
        },
        last_commit: Commit {
            height: 9,
            block_id: chain.last_block_id.clone(),
            quorum_hash: vec![3; 32],
            threshold_block_signature: vec![1; 96],
            ..Commit::empty()
        },
        last_block_id: chain.last_block_id.clone(),
        ..block
    }
}

#[test]
fn should_refuse_a_time_that_nobody_could_propose_again() {
    let chain = machine("chain", 0).chain;
    let judge = |nanos| chain.validate_block(&Yes, &next_block(&chain, nanos));
    assert_eq!(judge(0), Ok(()));
    assert_eq!(judge(MILLISECOND as i128), Ok(()));
    assert_eq!(judge(1), Err(ConsensusError::Time));

    // The first order is no first block of all: its proposer chose the time.
    for (chain_id, expected) in [
        ("chain", Ok(())),
        ("chain/orders", Err(ConsensusError::Time)),
    ] {
        let mut chain = machine(chain_id, 0).chain;
        Arc::make_mut(&mut chain).initial_height = 10;
        let judge = |nanos| {
            let block = Block {
                last_commit: Commit::empty(),
                ..next_block(&chain, nanos)
            };
            chain.validate_block(&Yes, &block)
        };
        assert_eq!(judge(0), Ok(()));
        assert_eq!(judge(1), expected, "{chain_id}");
    }
}

#[test]
fn should_refuse_evidence_that_there_is_no_room_for_without_a_look_at_it() {
    let mut env = Outside(Time(1_003 * SECOND as i128), None);
    for (chain_id, version, ordered_from) in
        [("chain/orders", 5, 5), ("chain", 5, 0), ("chain", 4, 0)]
    {
        let mut machine = machine(chain_id, 180 * SECOND);
        let params = &mut Arc::make_mut(&mut machine.chain).params;
        (params.consensus_version, params.ordered_from) = (version, ordered_from);
        params.evidence_max_bytes = 0;
        let block = Arc::new(Block {
            evidence: vec![pb::DuplicateVoteEvidence {
                total_voting_power: -1,
                ..Default::default()
            }],
            evidence_size: 1,
            ..next_block(&machine.chain, 0)
        });
        machine.state.proposal = Some(proposal(&block, -1));
        machine.state.proposal_block = Some(block.clone());
        let is_taken = version < 5 || machine.check_order(&mut env).expect("no halt");
        assert_eq!(is_taken, version < 5, "{chain_id} at version {version}");
        let error = ConsensusError::EvidenceTooLarge { got: 1, max: 0 };
        let refusal = machine.validate_block(&mut env, &block);
        assert_eq!(
            refusal,
            Err(error.into()),
            "{chain_id} at version {version}"
        );
    }
}

#[test]
fn should_learn_the_keys_of_its_quorum_later() {
    let known = machine("chain", 0).chain.validators.clone();
    let mut late = known.clone();
    late.validators[1].public_key = None;
    late.has_public_keys = false;
    let mut other = known.clone();
    other.quorum_hash = [8; 32];
    assert!(!late.learn_keys(&other), "it is another quorum");
    assert!(!late.learn_keys(&late.clone()));
    assert!(!late.has_public_keys);
    assert!(late.learn_keys(&known));
    assert_eq!(late, known);
    assert!(!late.learn_keys(&known), "there is nothing left to learn");
}

/// Where it takes long to sign and send, a proposal would come too late in ten rounds otherwise.
#[test]
fn should_give_a_proposal_more_time_in_each_round() {
    let latest = |version: i32, round: i32| {
        let params = ConsensusParams {
            consensus_version: version,
            message_delay: 800 * MILLISECOND,
            propose_delta: 200 * MILLISECOND,
            precision: 100 * MILLISECOND,
            ..params(5)
        };
        let start = Time(1_000 * SECOND as i128);
        let is_timely =
            |delay: &i64| params.is_timely(start, start.plus(delay * MILLISECOND), round);
        (0..100_000).step_by(100).take_while(is_timely).last()
    };
    let all = |version| [0, 1, 5, 9, 10].map(|round| latest(version, round));
    assert_eq!(all(5), [900, 1100, 1900, 2700, 5700].map(Some));
    // Before version 5 the time only doubles every ten rounds.
    for version in 0..5 {
        for round in 0..60 {
            let expected = (800 << (round / 10)) + 100;
            assert_eq!(latest(version, round), Some(expected), "{version} {round}");
        }
    }
    assert!(latest(5, i32::MAX).is_some());
}

#[test]
fn should_take_the_seed_of_the_last_block_exactly_when_it_is_due() {
    let mut chain = ChainState::clone(&machine("chain", 0).chain);
    let seed = |height| {
        Some(BlockSeed {
            height,
            signature: [1; 96],
        })
    };
    let judge = |chain: &ChainState, last_block_seed| {
        let block = Block {
            last_block_seed,
            ..next_block(chain, 0)
        };
        chain.validate_block(&Yes, &block).is_ok()
    };
    assert!(judge(&chain, None));
    assert!(!judge(&chain, seed(9)));
    chain.is_seed_due = true;
    assert!(!judge(&chain, None));
    assert!(judge(&chain, seed(9)));
    assert!(!judge(&chain, seed(8)));
    assert_eq!(
        chain.check_seed(&No, seed(9).as_ref()),
        Err(ConsensusError::Signature("block seed"))
    );
}

/// A proposer names an earlier round whose majority was for its block. Only a true one counts.
#[test]
fn should_judge_only_what_a_quorum_took() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Votes {
        ForIt,
        TwoOfFour,
        ForAnother,
        ForNothing,
        OtherState,
        InLaterRound,
    }
    let judge = |version: i32, older: bool, votes: Votes, pol_round: i32, round: i32| {
        let chain_id = if version == 5 {
            "chain/orders"
        } else {
            "chain"
        };
        let mut machine = machine(chain_id, 0);
        if version == 5 {
            let ready = Input::Ready {
                height: 10,
                is_careful: false,
            };
            let mut env = Outside(Time(1_003 * SECOND as i128), None);
            machine.step(ready, &mut env).unwrap();
        }
        let mut chain = (*machine.chain).clone();
        chain.params.consensus_version = version;
        if version < 5 {
            chain.params.ordered_from = 0;
        }
        chain.params.block_interval = 0;
        machine.chain = Arc::new(chain);
        machine.config.times_repeated_blocks = older;
        let (mut order, _, _) = block(false);
        order.header.core_chain_locked_height = 1;
        let proposer = machine.chain.proposer(round).unwrap();
        order.header.proposer_pro_tx_hash = proposer.to_vec();
        let id = match votes {
            Votes::ForAnother => BlockId {
                hash: vec![5; 32],
                ..order.id.clone()
            },
            Votes::OtherState => BlockId {
                state_id: vec![5; 32],
                ..order.id.clone()
            },
            Votes::ForNothing => BlockId::default(),
            _ => order.id.clone(),
        };
        let at = i32::from(votes == Votes::InLaterRound);
        machine.votes.set_round(4, &machine.chain.validators);
        let count = if votes == Votes::TwoOfFour { 2 } else { 3 };
        for index in 1..=count as u8 {
            let vote = Arc::new(Vote {
                vote_type: VoteType::Prevote,
                height: 10,
                round: at,
                block_id: id.clone(),
                pro_tx_hash: [index; 32],
                index: i32::from(index) - 1,
                signature: vec![1; 96],
                extensions: Vec::new(),
            });
            let chain = machine.chain.clone();
            let electorate = Electorate {
                bls: &Yes,
                chain_id: &chain.chain_id,
                validators: &chain.validators,
            };
            assert_eq!(machine.votes.add(electorate, &vote, true), Ok(true));
        }
        machine.state.round = round;
        machine.state.proposal = Some(proposal(&order, pol_round));
        machine.state.proposal_receive_time = order.time().plus(3600 * SECOND);
        machine.state.proposal_block = Some(Arc::new(order));
        let mut env = Outside(Time(1_003 * SECOND as i128), None);
        let checked = machine.check_proposal().map_err(|error| error.to_string());
        (checked, machine.check_order(&mut env).unwrap())
    };
    for version in 1..=5 {
        for older in [false, true] {
            for votes in [
                Votes::ForIt,
                Votes::TwoOfFour,
                Votes::ForAnother,
                Votes::ForNothing,
                Votes::OtherState,
                Votes::InLaterRound,
            ] {
                for pol_round in [-1, 0, 1, 2, i32::MAX, i32::MIN] {
                    let (checked, ordered) = judge(version, older, votes, pol_round, 1);
                    let good = votes == Votes::ForIt && pol_round == 0 && (version == 5 || !older);
                    let what = format!("{version} {older} {votes:?} {pol_round}: {checked:?}");
                    assert_eq!(checked.is_ok(), good, "{what}");
                    if !good {
                        assert!(checked.unwrap_err().contains("timely"), "{what}");
                    }
                    assert_eq!(ordered, good || version < 5, "{what}");
                }
            }
        }
    }
}
