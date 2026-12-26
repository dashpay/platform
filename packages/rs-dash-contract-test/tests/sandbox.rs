//! The example on a Platform of its own: signed transactions, native storage, fees.

mod common;

use common::{example, example_with};
use dash_contract_test::{arguments, Account, Sandbox};
use dash_sdk_contract::prelude::{Asset, CountAndSum, DocumentId, Error};
use dashvm::abi::MAIN_BUCKET;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::document::DocumentV0Getters;
use dpp::fee::Credits;
use dpp::platform_value::Value;
use dpp::prelude::Identifier;
use dpp::smart_contract::action::{ContractDeposit, SmartContractAction};
use dpp::smart_contract::asset::{ContractAmount, ContractAsset};
use dpp::smart_contract::receipt::ContractCallFailure;
use std::collections::BTreeMap;

/// Five Dash.
const FUNDS: Credits = 500_000_000_000;

fn guest_id(id: Identifier) -> DocumentId {
    id.to_buffer().into()
}

fn create(
    sandbox: &mut Sandbox,
    player: &Account,
    contract_id: Identifier,
    class: &str,
    points: i64,
) -> DocumentId {
    sandbox
        .call(
            player,
            contract_id,
            "score.create",
            arguments![class.to_string(), points],
        )
        .expect("expected a score")
        .returned()
}

fn total(
    sandbox: &mut Sandbox,
    player: &Account,
    contract_id: Identifier,
    class: &str,
) -> CountAndSum {
    sandbox
        .call(
            player,
            contract_id,
            "score.total",
            arguments![class.to_string()],
        )
        .expect("expected a total")
        .returned()
}

#[test]
fn should_keep_scores_in_native_documents() {
    let mut sandbox = Sandbox::new();
    let owner = sandbox.create_account(FUNDS);
    let player = sandbox.create_account(FUNDS);
    let contract_id = sandbox.deploy(&owner, example());

    let chess = create(&mut sandbox, &player, contract_id, "chess", 7);
    create(&mut sandbox, &owner, contract_id, "chess", 5);
    let go = create(&mut sandbox, &player, contract_id, "go", 1_000);
    assert_eq!(
        total(&mut sandbox, &player, contract_id, "chess"),
        CountAndSum { count: 2, sum: 12 }
    );

    let documents = sandbox.documents(contract_id, "score");
    assert_eq!(documents.len(), 3);
    assert!(documents
        .iter()
        .all(|document| document.owner_id() == contract_id));

    // The second score is at the limit, so the first one stays as it is, too.
    let before = sandbox.balance(owner.id(), Asset::Credits);
    let error = sandbox
        .call(&owner, contract_id, "score.addPair", arguments![chess, go])
        .expect_err("expected an error");
    let ConsensusError::StateError(StateError::ContractCallFailedError(error)) = *error else {
        panic!("expected a failed call, got {error}");
    };
    assert!(
        matches!(
            error.failure(),
            ContractCallFailure::Rejected { code: 1, .. }
        ),
        "{error}"
    );
    assert!(sandbox.balance(owner.id(), Asset::Credits) < before);
    assert_eq!(total(&mut sandbox, &player, contract_id, "chess").sum, 12);

    // Nobody but the player adds to a score.
    let error = sandbox
        .call(&owner, contract_id, "score.add", arguments![chess, 1i64])
        .expect_err("expected an error");
    assert!(
        error
            .to_string()
            .contains(&Error::UNAUTHORIZED.message.to_string()),
        "{error}"
    );
    sandbox
        .call(&player, contract_id, "score.add", arguments![chess, 1i64])
        .expect("expected to add a point");
    assert_eq!(total(&mut sandbox, &player, contract_id, "chess").sum, 13);
}

#[test]
fn should_let_the_contract_pay_for_what_it_stores() {
    let paying = example_with("paying", |file, text| match file {
        "Cargo.toml" => text.replace(
            r#""callContracts"]"#,
            r#""callContracts", "credits"]

[workspace.metadata.dash-contract.policy]
deposits = { credits = true }"#,
        ),
        "scores/src/lib.rs" => text
            .replace(
                r#"write = "contract", "#,
                r#"write = "contract", storage_payer = "contract", "#,
            )
            .replace(
                "documents_mut::<Score>().edit(",
                "documents_mut::<Score>().paid_by(StoragePayer::Call).edit(",
            ),
        _ => text,
    });
    let mut sandbox = Sandbox::new();
    let owner = sandbox.create_account(FUNDS);
    let player = sandbox.create_account(FUNDS);
    let contract_id = sandbox.deploy(&owner, &paying);
    let arguments = arguments!["chess".to_string(), 7i64];
    let error = sandbox
        .call(&player, contract_id, "score.create", arguments)
        .expect_err("expected an error");
    assert!(error.to_string().contains("the bucket"), "{error}");

    let gift = ContractDeposit {
        bucket: MAIN_BUCKET.to_string(),
        amounts: vec![ContractAmount {
            asset: ContractAsset::Credits,
            amount: FUNDS / 100,
        }],
    };
    sandbox
        .act(&owner, contract_id, SmartContractAction::Deposit(gift))
        .expect("expected the contract to take a gift");
    let held = |sandbox: &Sandbox| sandbox.bucket(contract_id, MAIN_BUCKET, Asset::Credits);
    let first = create(&mut sandbox, &player, contract_id, "chess", 7);
    let second = create(&mut sandbox, &player, contract_id, "go", 5);
    let paid = FUNDS / 100 - held(&sandbox);
    assert!(paid > 0);

    // This method has its caller pay, so the contract gets its credits back.
    sandbox
        .call(
            &owner,
            contract_id,
            "score.addPair",
            arguments![first, second],
        )
        .expect("expected to add points");
    let refunded = held(&sandbox) + paid - FUNDS / 100;
    assert!(
        refunded > paid / 2 && refunded <= paid,
        "{refunded} of {paid}"
    );
}

#[test]
fn should_guard_the_comments_users_write() {
    let mut sandbox = Sandbox::new();
    let owner = sandbox.create_account(FUNDS);
    let player = sandbox.create_account(FUNDS);
    let contract_id = sandbox.deploy(&owner, example());
    let score = create(&mut sandbox, &player, contract_id, "chess", 7);

    let mut comment = |text: &str| {
        let properties = BTreeMap::from([
            ("score".to_string(), Value::Identifier(score.0)),
            ("text".to_string(), Value::Text(text.to_string())),
        ]);
        sandbox.create_document(&owner, contract_id, "comment", properties)
    };
    comment("Well played").expect("expected a comment");
    let error = comment("BOO").expect_err("expected an error");
    assert!(error.to_string().contains("do not shout"), "{error}");
    assert_eq!(sandbox.documents(contract_id, "comment").len(), 1);
}

#[test]
fn should_call_another_deployment_of_the_same_code() {
    let mut sandbox = Sandbox::new();
    let owner = sandbox.create_account(FUNDS);
    let here = sandbox.deploy(&owner, example());
    let there = sandbox.deploy(&owner, example());
    assert_ne!(here, there);
    create(&mut sandbox, &owner, here, "chess", 7);
    create(&mut sandbox, &owner, there, "chess", 5);

    let combined: CountAndSum = sandbox
        .call(
            &owner,
            here,
            "score.combined",
            arguments![guest_id(there), "chess".to_string()],
        )
        .expect("expected a total")
        .returned();
    assert_eq!(combined, CountAndSum { count: 2, sum: 12 });

    // A contract that is running is not called again.
    let error = sandbox
        .call(
            &owner,
            here,
            "score.combined",
            arguments![guest_id(here), "chess".to_string()],
        )
        .expect_err("expected an error");
    assert!(error.to_string().contains("running already"), "{error}");
}

#[test]
fn should_replace_one_module_and_keep_the_other() {
    let doubled = example_with("doubled", |file, text| match file {
        "points/src/lib.rs" => text.replace("checked_add(delta)", "checked_add(2 * delta)"),
        _ => text,
    });
    assert_eq!(
        doubled.modules["scores"].hash,
        example().modules["scores"].hash
    );
    assert_ne!(
        doubled.modules["points"].hash,
        example().modules["points"].hash
    );

    let mut sandbox = Sandbox::new();
    let owner = sandbox.create_account(FUNDS);
    let contract_id = sandbox.deploy(&owner, example());
    let score = create(&mut sandbox, &owner, contract_id, "chess", 7);

    sandbox.upgrade(&owner, contract_id, &doubled);
    assert_eq!(sandbox.state(contract_id).active_version, Some(2));
    sandbox
        .call(&owner, contract_id, "score.add", arguments![score, 3i64])
        .expect("expected to add points");
    assert_eq!(total(&mut sandbox, &owner, contract_id, "chess").sum, 13);
}
