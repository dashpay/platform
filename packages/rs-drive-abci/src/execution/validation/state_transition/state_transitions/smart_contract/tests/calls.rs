//! Calling contracts: what a call is told, what it may take, how it fails and what it costs.

use super::blocks::padded;
use super::*;
use dpp::smart_contract::abi::context::{Amount, Asset, Caller, Right};
use dpp::smart_contract::abi::host::{ContractCall, Payment, Recipient};
use dpp::smart_contract::action::ContractDeposit;

const IDENTITY_INSUFFICIENT_BALANCE: u32 = 40210;
const CONTRACT_METHOD_NOT_CALLABLE: u32 = 41604;
const CONTRACT_DEPOSIT_NOT_ACCEPTED: u32 = 41612;

fn credit(amount: u64) -> Amount {
    Amount {
        asset: Asset::Credits,
        amount,
    }
}

fn pay(actor: &Actor, amount: u64) -> HostRequest {
    HostRequest::Pay {
        bucket: MAIN.to_string(),
        asset: Asset::Credits,
        payments: vec![payment(actor, amount)],
    }
}

fn payment(actor: &Actor, amount: u64) -> Payment {
    Payment {
        recipient: Recipient::Identity(actor.id().to_buffer()),
        amount,
    }
}

#[tokio::test]
async fn should_tell_the_contract_who_called_with_what() {
    let world = World::new().await;
    let call = world
        .call(ContractMethodCall {
            deposits: vec![credits(5_000)],
            rights: vec![pull(credits(700))],
            ..run(&[Step::Ask(HostRequest::Context), Step::Return])
        })
        .await;
    let HostResponse::Context(context) = call.returned() else {
        panic!("expected the context");
    };
    let user = world.user.id().to_buffer();
    assert_eq!(context.signer, Some(user));
    assert_eq!(context.caller, Caller::Identity(user));
    assert_eq!(context.contract_id, world.id().to_buffer());
    assert_eq!(context.contract_owner_id, world.owner.id().to_buffer());
    assert_eq!((context.version, context.method.as_str()), (1, RUN));
    assert_eq!(context.block.time_ms, world.now_ms.get());
    assert_eq!(context.deposits, [credit(5_000)]);
    assert_eq!(context.deposit_bucket, MAIN);
    assert_eq!(context.rights, [Right::Pull(credit(700))]);
    assert_eq!(world.bucket(MAIN), 5_000);

    let receipt = call.receipt.expect("expected a receipt");
    let receipt = receipt.v0();
    assert_eq!((receipt.method.as_str(), receipt.version), (RUN, 1));
    assert!(receipt.units > 0 && receipt.fee > receipt.units);
}

#[tokio::test]
async fn should_undo_everything_a_failed_call_did_but_its_price() {
    let world = World::new().await;
    let before = world.balance(&world.user);
    let deposits = || vec![credits(1_000_000)];
    for (step, expected) in [
        (
            Step::Reject,
            ContractCallFailure::Rejected {
                contract_id: world.id(),
                code: REJECTION,
                message: "no".to_string(),
            },
        ),
        (Step::Trap, ContractCallFailure::Trapped),
        (Step::Spin, ContractCallFailure::OutOfUnits),
        (
            Step::Ask(pay(&world.owner, 1_000_000)),
            ContractCallFailure::Request {
                refusal: ContractRequestRefusal::BalanceTooLow,
            },
        ),
    ] {
        let owner_before = world.balance(&world.owner);
        let call = world
            .call(ContractMethodCall {
                deposits: deposits(),
                ..run(&[Step::Ask(pay(&world.owner, 400)), step])
            })
            .await;
        assert_eq!(call.failure(), expected);
        assert_eq!(world.bucket(MAIN), 0, "{expected:?}");
        assert_eq!(world.balance(&world.owner), owner_before, "{expected:?}");
    }
    let spent = before - world.balance(&world.user);
    assert!(spent < 4 * MAX_FEE, "no deposit was kept");

    let call = world
        .call(ContractMethodCall {
            deposits: deposits(),
            ..run(&[Step::Ask(pay(&world.owner, 400))])
        })
        .await;
    assert_success(&call.result);
    assert_eq!(world.bucket(MAIN), 999_600);
}

#[tokio::test]
async fn should_pay_many_recipients_with_one_request() {
    let world = World::new().await;
    let to_bucket = |bucket: &str, amount| Payment {
        recipient: Recipient::Contract {
            contract_id: world.id().to_buffer(),
            bucket: bucket.to_string(),
        },
        amount,
    };
    let pay_all = |payments| HostRequest::Pay {
        bucket: MAIN.to_string(),
        asset: Asset::Credits,
        payments,
    };
    let owner_before = world.balance(&world.owner);
    let call = world
        .call(ContractMethodCall {
            deposits: vec![credits(10_000)],
            ..run(&[Step::Ask(pay_all(vec![
                payment(&world.owner, 100),
                to_bucket("vault", 30),
                payment(&world.owner, 5),
                to_bucket(MAIN, 7),
            ]))])
        })
        .await;
    assert_success(&call.result);
    assert_eq!(world.balance(&world.owner), owner_before + 105);
    assert_eq!(world.bucket("vault"), 30);
    assert_eq!(world.bucket(MAIN), 9_865);

    for (payments, refusal) in [
        (
            vec![to_bucket("vault", 9_865), to_bucket(MAIN, 1)],
            ContractRequestRefusal::BalanceTooLow,
        ),
        (
            vec![to_bucket("vault", 1), to_bucket("vault", 0)],
            ContractRequestRefusal::InvalidAmount,
        ),
        (
            vec![to_bucket("vault", 1); 101],
            ContractRequestRefusal::TooLong,
        ),
    ] {
        assert_eq!(world.refused(pay_all(payments)).await, refusal);
    }
    assert_eq!(world.bucket(MAIN), 9_865);
}

#[tokio::test]
async fn should_never_cost_more_than_the_signer_agreed_to() {
    let world = World::new().await;
    let spin = |max_fee| {
        world.call(ContractMethodCall {
            max_fee,
            ..run(&[Step::Spin])
        })
    };
    // A call that could not even pay for its receipt does not get into a block.
    let mut max_fee = MAX_UNITS / 5;
    let (before, call) = loop {
        let before = world.balance(&world.user);
        let call = spin(max_fee).await;
        if !matches!(
            call.result,
            StateTransitionExecutionResult::UnpaidConsensusError(_)
        ) {
            break (before, call);
        }
        assert_eq!(world.balance(&world.user), before);
        max_fee += MAX_UNITS / 5;
    };
    assert_eq!(call.failure(), ContractCallFailure::OutOfFee);
    assert!(before - world.balance(&world.user) <= max_fee);
    assert_eq!(
        spin(max_fee + MAX_UNITS).await.failure(),
        ContractCallFailure::OutOfUnits
    );

    let before = world.balance(&world.user);
    let call = world
        .call(ContractMethodCall {
            max_fee: before + 1,
            ..run(&[])
        })
        .await;
    assert!(matches!(
        call.result,
        StateTransitionExecutionResult::UnpaidConsensusError(error)
            if dpp::consensus::codes::ErrorWithCode::code(&error) == IDENTITY_INSUFFICIENT_BALANCE
    ));
    assert_eq!(world.balance(&world.user), before);

    // All the signer has is enough for what it agreed to and what it hands over.
    let call = world
        .call(ContractMethodCall {
            max_fee: before - 1_000,
            deposits: vec![credits(1_000)],
            ..run(&[])
        })
        .await;
    assert_success(&call.result);
    assert_eq!(world.bucket(MAIN), 1_000);
}

#[tokio::test]
async fn should_take_from_the_signer_only_what_it_allowed() {
    let world = World::new().await;
    let take = |amount| {
        Step::Ask(HostRequest::Pull {
            bucket: "tips".to_string(),
            amount: credit(amount),
        })
    };
    let rights = || vec![pull(credits(1_000))];
    let call = world
        .call(ContractMethodCall {
            rights: rights(),
            ..run(&[take(600), take(400)])
        })
        .await;
    assert_success(&call.result);
    assert_eq!(world.bucket("tips"), 1_000);

    let call = world
        .call(ContractMethodCall {
            rights: rights(),
            ..run(&[take(600), take(401)])
        })
        .await;
    assert_eq!(
        call.failure(),
        ContractCallFailure::Request {
            refusal: ContractRequestRefusal::NoRight
        }
    );
    assert_eq!(world.bucket("tips"), 1_000);
}

#[tokio::test]
async fn should_take_gifts_the_contract_accepts() {
    let world = World::new().await;
    let gift = |bucket: &str| {
        SmartContractAction::Deposit(ContractDeposit {
            bucket: bucket.to_string(),
            amounts: vec![credits(3_000)],
        })
    };
    let before = world.balance(&world.user);
    let give = world.act(&world.user, gift(MAIN)).await;
    world.succeed(vec![give]);
    assert_eq!(world.bucket(MAIN), 3_000);
    assert!(before - world.balance(&world.user) > 3_000);
    let give = world.act(&world.user, gift("other")).await;
    assert_paid_with_code(&world.process(give), CONTRACT_DEPOSIT_NOT_ACCEPTED);

    let closed = World::with_manifest(|manifest| {
        manifest.policy.deposits = Deposits::default();
        manifest.methods[0].deposits = Deposits::default();
        manifest.methods[0].callers.identities = false;
    })
    .await;
    let give = closed.act(&closed.user, gift(MAIN)).await;
    assert_paid_with_code(&closed.process(give), CONTRACT_DEPOSIT_NOT_ACCEPTED);
    let call = closed.call(run(&[])).await;
    assert_paid_with_code(&call.result, CONTRACT_METHOD_NOT_CALLABLE);
}

/// A gift names no fee of its own, so what the key that signs may still spend is its limit.
#[tokio::test]
async fn should_not_spend_more_on_a_gift_than_the_key_that_signs_may() {
    let mut world = World::new().await;
    world.mint(super::tokens::identity(&world.owner), 100).await;
    let key_id = world.add_key_with_a_budget();
    let budget = || {
        world
            .platform
            .drive
            .fetch_identity_key_remaining_budget(
                world.owner.id().to_buffer(),
                key_id,
                None,
                PlatformVersion::latest(),
            )
            .expect("expected to fetch the budget of a key")
            .expect("expected a key with a budget")
    };
    // With a token, whose move costs more to write than the least fee leaves room for.
    let tokens = ContractAmount {
        asset: ContractAsset::Token {
            token_id: world.token_id(),
        },
        amount: 10,
    };
    let give = async |amount| {
        let gift = SmartContractAction::Deposit(ContractDeposit {
            bucket: MAIN.to_string(),
            amounts: vec![credits(amount), tokens],
        });
        let nonce = world.owner.contract_nonce();
        world.process(act_with_key(&world.owner, key_id, world.id(), gift, nonce).await)
    };

    // The whole budget leaves nothing for the fee. The refusal says what the least fee is.
    let all = budget();
    let refused = give(all).await;
    let StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::StateError(
        StateError::IdentityPublicKeyBudgetExceededError(error),
    )) = &refused
    else {
        panic!("expected a gift beyond the budget of the key, got {refused:?}");
    };
    let least_fee = error.required_budget() - all;
    assert_eq!(budget(), all);

    // With exactly that left over, the writes of the gift itself are not covered: it fails, is
    // paid for, and hands nothing over.
    let before = world.balance(&world.owner);
    let result = give(all - least_fee).await;
    let spent = before - world.balance(&world.owner);
    assert!(spent > 0 && spent <= least_fee, "{spent}: {result:?}");
    assert_eq!(budget(), all - spent);
    assert_eq!(world.bucket(MAIN), 0);
    assert_eq!(world.bucket_tokens(MAIN), None);

    // With room for them it is carried out, and the key has spent the gift and its fee.
    let before = world.balance(&world.owner);
    let (left, gift) = (budget(), 1_000_000_000);
    assert_success(&give(gift).await);
    let spent = before - world.balance(&world.owner);
    assert!(spent > gift);
    assert_eq!(budget(), left - spent);
    assert_eq!(world.bucket(MAIN), gift);
}

#[tokio::test]
async fn should_call_another_contract_as_itself() {
    let mut world = World::new().await;
    let other_id = world.add_contract().await;
    let call = |arguments: &[Step], rights| ContractCall {
        contract_id: other_id.to_buffer(),
        method: RUN.to_string(),
        arguments: script(arguments).to_vec(),
        bucket: MAIN.to_string(),
        deposits: vec![credit(250)],
        rights,
    };
    let context = || [Step::Ask(HostRequest::Context), Step::Return];

    let outer = world
        .call(ContractMethodCall {
            deposits: vec![credits(1_000)],
            rights: vec![pull(credits(80))],
            ..run(&[
                Step::Ask(HostRequest::CallContract(call(
                    &context(),
                    vec![Right::Pull(credit(30))],
                ))),
                Step::Return,
            ])
        })
        .await;
    let HostResponse::Returned(inner) = outer.returned() else {
        panic!("expected what the other contract returned");
    };
    let HostResponse::Context(context) = decode(&inner).expect("expected an answer") else {
        panic!("expected the context of the inner call");
    };
    assert_eq!(context.signer, Some(world.user.id().to_buffer()));
    assert_eq!(context.caller, Caller::Contract(world.id().to_buffer()));
    assert_eq!(context.contract_id, other_id.to_buffer());
    assert_eq!(context.deposits, [credit(250)]);
    assert_eq!(context.rights, [Right::Pull(credit(30))]);
    assert_eq!(world.bucket(MAIN), 750);

    // More than it was allowed itself, a call back into itself, and a failure further in.
    let refused = |refusal| ContractCallFailure::Request { refusal };
    let back = HostRequest::CallContract(ContractCall {
        contract_id: world.id().to_buffer(),
        deposits: vec![],
        ..call(&[], vec![])
    });
    for (inner, expected) in [
        (
            call(&[], vec![Right::Pull(credit(81))]),
            refused(ContractRequestRefusal::NoRight),
        ),
        (
            call(&[Step::Ask(back)], vec![]),
            refused(ContractRequestRefusal::Reentrant),
        ),
        (
            call(&[Step::Reject], vec![]),
            ContractCallFailure::Rejected {
                contract_id: other_id,
                code: REJECTION,
                message: "no".to_string(),
            },
        ),
    ] {
        let outer = world
            .call(ContractMethodCall {
                rights: vec![pull(credits(80))],
                ..run(&[Step::Ask(HostRequest::CallContract(inner))])
            })
            .await;
        assert_eq!(outer.failure(), expected);
        assert_eq!(world.bucket(MAIN), 750);
    }
}

/// Each of them is looked through for each of the others, all the way down.
#[tokio::test]
async fn should_pass_on_no_more_amounts_than_a_signer_may() {
    let mut world = World::new().await;
    let other_id = world.add_contract().await;
    let limits = &PlatformVersion::latest().system_limits.smart_contracts;
    let limits = &limits.as_ref().expect("expected the limits").call;
    let too_many = usize::from(limits.max_amounts) + 1;
    let call = |deposits, rights| {
        HostRequest::CallContract(ContractCall {
            contract_id: other_id.to_buffer(),
            method: RUN.to_string(),
            arguments: vec![],
            bucket: MAIN.to_string(),
            deposits,
            rights,
        })
    };
    for request in [
        call(vec![], vec![Right::Pull(credit(0)); too_many]),
        call(vec![credit(0); too_many], vec![]),
    ] {
        assert_eq!(
            world.refused(request).await,
            ContractRequestRefusal::TooLong
        );
    }
}

#[tokio::test]
async fn should_leave_out_what_a_block_has_no_units_for() {
    let world = World::new().await;
    let limits = &PlatformVersion::latest().system_limits.smart_contracts;
    let limits = &limits.as_ref().expect("expected the limits").call;
    let fitting = (limits.max_units_per_block / MAX_UNITS) as usize;
    let mut calls = vec![];
    for _ in 0..=fitting {
        let call = SmartContractAction::Call(run(&[Step::Spin]));
        calls.push(world.act(&world.user, call).await);
    }
    let results = world.block(calls);
    let paid = results
        .iter()
        .filter(|result| {
            matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError { .. }
            )
        })
        .count();
    assert_eq!(paid, fitting);
    assert!(
        matches!(
            results[fitting],
            StateTransitionExecutionResult::NotExecuted(_)
        ),
        "{:?}",
        results[fitting]
    );
}

/// Building it is paid for whether or not the node still has it in memory.
#[tokio::test]
async fn should_pay_once_for_each_contract_it_uses() {
    let mut world = World::new().await;
    let first_id = world.id();
    let other_id = world.register(|contract| padded(contract, 20_000)).await;
    world.turn_to(first_id);
    let price = world.cost_to_build(other_id);
    let fee = async |steps: &[Step]| world.call(run(steps)).await.processing_fee();
    let read = |contract_id: Option<Identifier>| {
        Step::Ask(HostRequest::GetDocument {
            contract_id: contract_id.map(|id| id.to_buffer()),
            document_type: NOTE.to_string(),
            id: [0; 32],
        })
    };

    let alone = fee(&[]).await;
    let own = fee(&[read(None)]).await - alone;
    assert!(own < price / 2, "{own}");
    let once = fee(&[read(Some(other_id))]).await - alone;
    assert!(once > price, "{once}");
    let again = fee(&[read(Some(other_id)), read(Some(other_id))]).await - alone - once;
    assert!(again < price / 2, "{again}");
}
