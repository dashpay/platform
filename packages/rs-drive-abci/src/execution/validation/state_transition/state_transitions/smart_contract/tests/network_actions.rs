//! What the evonodes can do against a contract.

use super::*;
use crate::execution::validation::state_transition::state_transitions::contract_user_moderation::tests::assert_unpaid_with_code;
use dpp::smart_contract::action::ContractDeposit;
use dpp::smart_contract::network_action::{ContractActionObstacle, ContractNetworkAction};
use dpp::smart_contract::poll::ContractPollOutcome;

const SMART_CONTRACT_STOPPED: u32 = 41601;
const CONTRACT_POLL_NOT_FOUND: u32 = 41613;
const CONTRACT_NETWORK_ACTION_NOT_APPLICABLE: u32 = 41617;
const WEEK_MS: u64 = 7 * 24 * HOUR_MS;

impl World {
    /// Has a stranger propose an action, and returns what the evonodes vote on.
    async fn propose(&self, action: ContractNetworkAction) -> ContractPollSubject {
        let nonce = self.user.contract_nonce();
        let propose = act_on(
            &self.user,
            self.id(),
            SmartContractAction::ProposeNetworkAction {
                network_action: action.clone(),
            },
            nonce,
        )
        .await;
        self.succeed(vec![propose]);
        ContractPollSubject::NetworkAction {
            proposer_id: self.user.id(),
            nonce,
            action,
        }
    }

    /// Proposes an action, has it approved, and lets the next block carry it out.
    pub(super) async fn carry_out(&mut self, action: ContractNetworkAction) -> ContractPollOutcome {
        let subject = self.propose(action).await;
        self.approve(subject.clone()).await;
        self.block(vec![]);
        self.outcome(&subject)
    }

    fn outcome(&self, subject: &ContractPollSubject) -> ContractPollOutcome {
        self.poll(subject)
            .expect("expected the poll to be kept")
            .v0()
            .outcome
            .clone()
    }

    fn gift(&self) -> SmartContractAction {
        SmartContractAction::Deposit(ContractDeposit {
            bucket: MAIN.to_string(),
            amounts: vec![credits(9_000)],
        })
    }
}

#[tokio::test]
async fn should_freeze_and_unfreeze_a_contract() {
    let mut world = World::new().await;
    assert_eq!(
        world.carry_out(ContractNetworkAction::Freeze).await,
        ContractPollOutcome::Applied
    );
    assert!(world.state().frozen_by_network);
    let frozen = ContractMethodCall {
        method: RUN_FROZEN.to_string(),
        ..run(&[])
    };
    for call in [run(&[]), frozen] {
        assert_paid_with_code(&world.call(call).await.result, SMART_CONTRACT_STOPPED);
    }
    // It can still be given something, and new code, which leaves it frozen.
    let give = world.act(&world.user, world.gift()).await;
    world.succeed(vec![give]);
    world.deploy(1, |_| {}).await;
    world.get_ready(2).await;
    world.block(vec![]);
    world.pass(2 * HOUR_MS);
    world.block(vec![]);
    let state = world.state();
    assert_eq!(
        (state.active_version, state.frozen_by_network),
        (Some(2), true)
    );

    let again = world
        .act(
            &world.user,
            SmartContractAction::ProposeNetworkAction {
                network_action: ContractNetworkAction::Freeze,
            },
        )
        .await;
    assert_paid_with_code(
        &world.process(again),
        CONTRACT_NETWORK_ACTION_NOT_APPLICABLE,
    );
    world.carry_out(ContractNetworkAction::Unfreeze).await;
    assert_success(&world.call(run(&[])).await.result);
}

#[tokio::test]
async fn should_give_a_proposal_a_week() {
    let mut world = World::new().await;
    let late = world.propose(ContractNetworkAction::Freeze).await;
    let opened_at_ms = world.now_ms.get();
    let poll_id = late.poll_id(world.id()).expect("expected the poll");
    for index in 0..3 {
        let vote = world.vote(index, poll_id, true).await;
        world.succeed(vec![vote]);
    }
    assert_eq!(world.outcome(&late), ContractPollOutcome::Open);
    // The fourth vote comes in the last block before the deadline, and no block counts it.
    world.now_ms.set(opened_at_ms + WEEK_MS - SECOND_MS - 1);
    let vote = world.vote(3, poll_id, true).await;
    world.succeed(vec![vote]);
    world.block(vec![]);
    assert_eq!(world.outcome(&late), ContractPollOutcome::Expired);
    assert!(!world.state().frozen_by_network);
    let vote = world.vote(4, poll_id, true).await;
    assert_unpaid_with_code(&world.process(vote), CONTRACT_POLL_NOT_FOUND);
}

#[tokio::test]
async fn should_find_an_approved_action_no_longer_applicable() {
    let mut world = World::new().await;
    let first = world.propose(ContractNetworkAction::Freeze).await;
    let second = world.propose(ContractNetworkAction::Freeze).await;
    world.approve(first.clone()).await;
    world.approve(second.clone()).await;
    world.block(vec![]);
    assert_eq!(world.outcome(&first), ContractPollOutcome::Applied);
    assert_eq!(
        world.outcome(&second),
        ContractPollOutcome::NotApplicable {
            obstacle: ContractActionObstacle::AlreadyFrozen
        }
    );
}
