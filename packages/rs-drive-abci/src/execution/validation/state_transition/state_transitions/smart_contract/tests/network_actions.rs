//! What the evonodes can do against a contract.

use super::*;
use crate::execution::validation::state_transition::state_transitions::contract_user_moderation::tests::assert_unpaid_with_code;
use dpp::smart_contract::abi::host::{Recipient, TokenAction};
use dpp::smart_contract::action::ContractDeposit;
use dpp::smart_contract::network_action::{
    ContractActionObstacle, ContractNetworkAction, ContractTokenRecovery,
};
use dpp::smart_contract::poll::ContractPollOutcome;
use drive::drive::smart_contracts::paths::{ContractPart, SmartContractTree};
use drive::grovedb::Element;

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

#[tokio::test]
async fn should_wipe_a_contract_for_good() {
    let mut world = World::new().await;
    let mint = HostRequest::IssueToken {
        position: 0,
        action: TokenAction::Mint {
            recipient: Recipient::Identity(world.user.id().to_buffer()),
            amount: 100,
        },
    };
    let call = world
        .call(ContractMethodCall {
            deposits: vec![credits(50_000)],
            ..run(&[Step::Ask(mint)])
        })
        .await;
    assert_success(&call.result);
    assert!(world.receipt(call.receipt_id).is_some());

    assert_eq!(
        world.carry_out(ContractNetworkAction::Wipe).await,
        ContractPollOutcome::Applied
    );
    assert_eq!(world.bucket(MAIN), 0);
    let state = world.state();
    assert!(state.wiped && state.active_version == Some(1));

    // Nothing of it can be used any more, however long the cleaning takes.
    assert_paid_with_code(&world.call(run(&[])).await.result, SMART_CONTRACT_STOPPED);
    let give = world.act(&world.user, world.gift()).await;
    assert_paid_with_code(&world.process(give), SMART_CONTRACT_STOPPED);
    for _ in 0..10 {
        world.block(vec![]);
    }
    assert_eq!(world.receipt(call.receipt_id), None);
    assert_eq!(world.tokens(world.user.id()), None);
    assert!(world.state().wiped, "what is left says that it was wiped");
    for action in [
        ContractNetworkAction::Unfreeze,
        ContractNetworkAction::Freeze,
        ContractNetworkAction::Wipe,
    ] {
        let propose = world
            .act(
                &world.user,
                SmartContractAction::ProposeNetworkAction {
                    network_action: action,
                },
            )
            .await;
        assert_paid_with_code(
            &world.process(propose),
            CONTRACT_NETWORK_ACTION_NOT_APPLICABLE,
        );
    }
}

#[tokio::test]
async fn should_go_on_making_blocks_when_a_wiped_contract_cannot_be_cleaned() {
    let mut world = World::new().await;
    let call = world
        .call(ContractMethodCall {
            deposits: vec![credits(50_000)],
            ..run(&[])
        })
        .await;
    assert_success(&call.result);
    let platform_version = PlatformVersion::latest();
    let receipts = SmartContractTree::contract_part(world.id(), ContractPart::Receipts).path();
    let receipts: Vec<_> = receipts.iter().map(Vec::as_slice).collect();
    let drive = &world.platform.drive;
    drive
        .grove
        .insert(
            receipts.as_slice(),
            call.receipt_id.as_slice(),
            Element::new_item(vec![0xff]),
            None,
            None,
            &platform_version.drive.grove_version,
        )
        .unwrap()
        .expect("expected to overwrite the receipt");

    assert_eq!(
        world.carry_out(ContractNetworkAction::Wipe).await,
        ContractPollOutcome::Applied
    );
    world.block(vec![]);
    let left = world
        .platform
        .drive
        .fetch_contracts_to_clean(1, None, platform_version)
        .expect("expected to read the queue");
    assert!(left.is_empty());
    // What the step removed before it failed is there again, and pays nobody.
    assert_eq!(world.bucket(MAIN), 50_000);
    assert_paid_with_code(&world.call(run(&[])).await.result, SMART_CONTRACT_STOPPED);
}

/// Tokens of another contract that a wiped one held are no fees and no supply to destroy: the
/// evonodes give them to whom they decide.
#[tokio::test]
async fn should_recover_the_tokens_a_wiped_contract_held() {
    let mut world = World::new().await;
    let holder_id = world.add_contract().await;
    let token_id = world.token_id();
    let mint = HostRequest::IssueToken {
        position: 0,
        action: TokenAction::Mint {
            recipient: Recipient::Contract {
                contract_id: holder_id.to_buffer(),
                bucket: MAIN.to_string(),
            },
            amount: 100,
        },
    };
    assert_eq!(world.ask(mint).await, HostResponse::Done);
    let holder = token_holder_id(holder_id, MAIN);
    assert_eq!(world.tokens(holder), Some(100));

    world.turn_to(holder_id);
    let recover = |amount| ContractNetworkAction::RecoverTokens {
        recovery: ContractTokenRecovery {
            bucket: MAIN.to_string(),
            token_id,
            amount,
            recipient_id: world.owner.id(),
        },
    };
    let (some, too_much) = (recover(60), recover(41));
    assert_eq!(
        world.carry_out(ContractNetworkAction::Wipe).await,
        ContractPollOutcome::Applied
    );
    for _ in 0..10 {
        world.block(vec![]);
    }
    let balance_of = |world: &World, holder_id: Identifier| {
        world
            .platform
            .drive
            .fetch_identity_token_balance(
                token_id.to_buffer(),
                holder_id.to_buffer(),
                None,
                PlatformVersion::latest(),
            )
            .expect("expected to fetch a token balance")
    };
    assert_eq!(balance_of(&world, holder), Some(100));
    assert_eq!(world.carry_out(some).await, ContractPollOutcome::Applied);
    assert_eq!(balance_of(&world, holder), Some(40));
    assert_eq!(balance_of(&world, world.owner.id()), Some(60));
    let propose = world
        .act(
            &world.user,
            SmartContractAction::ProposeNetworkAction {
                network_action: too_much,
            },
        )
        .await;
    assert_paid_with_code(
        &world.process(propose),
        CONTRACT_NETWORK_ACTION_NOT_APPLICABLE,
    );
}
