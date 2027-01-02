//! The example as WebAssembly, in the engine of the network.

mod common;

use common::example;
use dash_contract_test::{arguments, Compiled, Failure, MemoryHost, Refusal};
use dash_sdk_contract::prelude::*;
use dashvm::abi::host::HostRequest;
use dashvm::abi::predicate::{DocumentAction, PredicateInput, PredicateOutput};
use dashvm::abi::value::{Document, Properties};
use dpp::smart_contract::refusal::ContractRequestRefusal;

const ALICE: [u8; 32] = [0xa1; 32];
const BOB: [u8; 32] = [0xb0; 32];

fn create(
    contract: &Compiled,
    host: &mut MemoryHost,
    class: &str,
    points: i64,
) -> std::result::Result<DocumentId, Failure> {
    let created = contract.call(host, "score.create", arguments![class.to_string(), points])?;
    Ok(created.value)
}

fn total(contract: &Compiled, host: &mut MemoryHost, class: &str) -> CountAndSum {
    contract
        .call(host, "score.total", arguments![class.to_string()])
        .expect("expected a total")
        .value
}

#[test]
fn should_store_change_and_count_scores() {
    let contract = Compiled::new(example());
    let mut host = MemoryHost::for_package(example());
    host.call_as(ALICE);
    let alice = create(&contract, &mut host, "chess", 7).expect("expected a score");
    host.call_as(BOB);
    create(&contract, &mut host, "chess", 5).expect("expected a score");
    create(&contract, &mut host, "go", 100).expect("expected a score");
    assert_eq!(
        total(&contract, &mut host, "chess"),
        CountAndSum { count: 2, sum: 12 }
    );

    host.call_as(ALICE);
    let added = contract
        .call::<()>(&mut host, "score.add", arguments![alice, 3i64])
        .expect("expected to add points");
    assert!(added.units > 0);
    assert_eq!(total(&contract, &mut host, "chess").sum, 15);
}

#[test]
fn should_undo_a_call_that_failed_halfway() {
    let contract = Compiled::new(example());
    let mut host = MemoryHost::for_package(example());
    host.call_as(ALICE);
    let low = create(&contract, &mut host, "chess", 1).expect("expected a score");
    let high = create(&contract, &mut host, "go", 1_000).expect("expected a score");

    host.call_as(MemoryHost::OWNER);
    // The first score could take one more point, the second cannot.
    let error = contract
        .call::<()>(&mut host, "score.addPair", arguments![low, high])
        .expect_err("expected an error");
    assert_eq!(
        error,
        Failure::Rejected {
            code: 1,
            message: "the points are out of range".to_string()
        }
    );
    assert_eq!(total(&contract, &mut host, "chess").sum, 1);

    contract
        .call::<()>(&mut host, "settings.setMaxPoints", arguments![1_001i64])
        .expect("expected to raise the limit");
    contract
        .call::<()>(&mut host, "score.addPair", arguments![low, high])
        .expect("expected to add a point to both");
    assert_eq!(total(&contract, &mut host, "go").sum, 1_001);
}

#[test]
fn should_hold_the_code_to_the_schema() {
    let contract = Compiled::new(example());
    let mut host = MemoryHost::for_package(example());
    host.call_as(ALICE);
    // The code does not look at the name of a class.
    for class in [String::new(), "x".repeat(64)] {
        let error = create(&contract, &mut host, &class, 1).expect_err("expected an error");
        assert!(
            matches!(error, Failure::Refused(Refusal::Write(_))),
            "{error}"
        );
    }
    create(&contract, &mut host, "chess", 1).expect("expected a score");
    let error = create(&contract, &mut host, "chess", 2).expect_err("expected an error");
    assert!(error.to_string().contains("byPlayer"), "{error}");
}

#[test]
fn should_refuse_arguments_the_method_does_not_take() {
    let contract = Compiled::new(example());
    let mut host = MemoryHost::for_package(example());
    let ill = [
        arguments![],
        arguments!["chess".to_string()],
        arguments!["chess".to_string(), "seven".to_string()],
        arguments!["chess".to_string(), 7i64, 8i64],
    ];
    for arguments in ill {
        let error = contract
            .call::<DocumentId>(&mut host, "score.create", arguments)
            .expect_err("expected an error");
        assert!(
            matches!(error, Failure::Rejected { code, .. } if code == Error::ARGUMENTS.code),
            "{error}"
        );
    }
}

#[test]
fn should_hold_a_call_to_the_manifest() {
    let contract = Compiled::new(example());
    let mut host = MemoryHost::for_package(example());
    let total = |host: &mut MemoryHost| {
        contract.call::<CountAndSum>(host, "score.total", arguments!["chess".to_string()])
    };
    host.deposit(credits(1));
    let gift = total(&mut host).expect_err("expected the deposit to be refused");
    assert!(matches!(gift, Failure::NotAllowed(_)), "{gift}");
    // The deposit went back.
    total(&mut host).expect("expected a call without a deposit");

    assert_eq!(
        host.answer(HostRequest::SetFrozen { frozen: true }),
        Err(ContractRequestRefusal::Undeclared.into())
    );
    host.frozen = true;
    let frozen = total(&mut host).expect_err("expected the call to be refused");
    assert!(matches!(frozen, Failure::NotAllowed(_)), "{frozen}");
}

#[test]
fn should_ask_another_score_board() {
    let contract = Compiled::new(example());
    let mut host = MemoryHost::for_package(example());
    host.call_as(ALICE);
    create(&contract, &mut host, "chess", 7).expect("expected a score");
    let other = ContractId::from([0xcc; 32]);
    host.answer_call(other.0, "score.total", CountAndSum { count: 1, sum: 5 });
    let combined = contract
        .call::<CountAndSum>(
            &mut host,
            "score.combined",
            arguments![other, "chess".to_string()],
        )
        .expect("expected a total");
    assert_eq!(combined.value, CountAndSum { count: 2, sum: 12 });
}

#[test]
fn should_judge_comments() {
    let contract = Compiled::new(example());
    let mut host = MemoryHost::for_package(example());
    host.call_as(ALICE);
    let score = create(&contract, &mut host, "chess", 7).expect("expected a score");
    let judge = |text: &str| {
        let comment = Document {
            id: [9; 32],
            owner_id: BOB,
            revision: Some(1),
            created_at: Some(1),
            updated_at: None,
            properties: Properties::from_iter([
                ("score".to_string(), Value::Identifier(score.0)),
                ("text".to_string(), Value::Text(text.to_string())),
            ]),
        };
        contract
            .judge(
                &host,
                &PredicateInput {
                    document_type: "comment".to_string(),
                    action: DocumentAction::Create,
                    signer: BOB,
                    old: None,
                    new: Some(comment),
                    block: host.context.block.clone(),
                },
            )
            .expect("expected an answer")
            .value
    };
    assert_eq!(judge("Well played"), PredicateOutput::Allow);
    assert_eq!(
        judge("BOO"),
        PredicateOutput::Deny {
            code: 100,
            message: "do not shout".to_string()
        }
    );
}
