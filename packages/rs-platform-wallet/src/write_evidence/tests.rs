use super::test_waits::{full_wait, identity_with_balance, metadata, EXECUTED_AT};
use super::*;
use dash_sdk::platform::transition::batch::VerifiedTransactionReceipt;
use dpp::state_transition::proof_result::StateTransitionProofOutcome;
use std::collections::BTreeSet;

/// The evidence [`full_wait`] leaves, whatever its value was.
fn expected_wait() -> WaitResult {
    full_wait(())
}

#[test]
fn should_keep_everything_a_typed_wait_established_beside_its_value() {
    let written = Written::waited(WriteStep::IdentityTopUp, full_wait(7u64));

    assert_eq!(written.value, 7);
    assert_eq!(
        written.evidence.steps(),
        [StepEvidence {
            step: WriteStep::IdentityTopUp,
            wait: StepWait::Waited(expected_wait()),
        }]
    );
    let wait = written
        .evidence
        .wait_of(WriteStep::IdentityTopUp)
        .expect("the top-up was waited for");
    // The SDK's own reading of the evidence: a verified receipt with code 0 proves the
    // execution although the proof alone shows only the affected state.
    assert!(wait.is_execution_proved());
    assert_eq!(
        wait.receipt,
        Some(VerifiedTransactionReceipt {
            block_height: EXECUTED_AT,
            code: 0,
            gas_used: 123,
        })
    );
    assert_eq!(
        wait.verified_state_before_block()
            .map(|before| (&before.state, before.metadata.height)),
        Some((&identity_with_balance(900), EXECUTED_AT - 1))
    );
    assert_eq!(written.evidence.wait_of(WriteStep::IdentityCreate), None);
}

#[test]
fn should_keep_everything_a_general_wait_established_beside_its_proved_result() {
    let wait = StateTransitionWaitResult {
        outcome: StateTransitionProofOutcome::affected_state(identity_with_balance(1_000))
            .with_owner_balance(Some(1_000)),
        metadata: metadata(EXECUTED_AT),
        receipt: expected_wait().receipt,
        state_before_block: expected_wait().state_before_block,
    };

    let (result, evidence) = split_wait(wait);

    assert_eq!(result, identity_with_balance(1_000));
    assert_eq!(evidence, expected_wait());
}

#[test]
fn should_say_why_a_successful_step_has_no_wait() {
    let adopted =
        WriteEvidence::absent(WriteStep::IdentityCreate, AbsentWait::EarlierResultAdopted);

    assert_eq!(
        adopted.steps(),
        [StepEvidence {
            step: WriteStep::IdentityCreate,
            wait: StepWait::Absent(AbsentWait::EarlierResultAdopted),
        }]
    );
    assert_eq!(adopted.wait_of(WriteStep::IdentityCreate), None);
}

#[test]
fn should_keep_the_steps_of_a_write_in_the_order_they_were_sent() {
    let evidence = WriteEvidence::new(vec![
        StepEvidence {
            step: WriteStep::IdentityCreate,
            wait: StepWait::Absent(AbsentWait::EarlierResultAdopted),
        },
        StepEvidence {
            step: WriteStep::IdentityTopUp,
            wait: StepWait::Waited(expected_wait()),
        },
    ]);

    let names: Vec<_> = evidence.steps().iter().map(|s| s.step.name()).collect();
    assert_eq!(names, ["identity_create", "identity_top_up"]);
    assert_eq!(
        evidence.wait_of(WriteStep::IdentityTopUp),
        Some(&expected_wait())
    );
}

#[test]
fn should_carry_the_evidence_over_to_another_value() {
    let written = Written {
        value: (5u64, 6u64),
        evidence: WriteEvidence::waited(WriteStep::IdentityTopUp, expected_wait()),
    };

    let mapped = written.map(|(proved, _recorded)| proved);

    assert_eq!(mapped.value, 5);
    assert_eq!(
        mapped.evidence,
        WriteEvidence::waited(WriteStep::IdentityTopUp, expected_wait())
    );
}

/// A step's name is what a host reads: it does not change, and no two steps share one.
#[test]
fn should_name_each_step_of_the_document_token_contract_and_app_writes() {
    let names = [
        (WriteStep::DocumentCreate, "document_create"),
        (WriteStep::DocumentReplace, "document_replace"),
        (WriteStep::DocumentDelete, "document_delete"),
        (WriteStep::DocumentErase, "document_erase"),
        (WriteStep::DocumentTransfer, "document_transfer"),
        (WriteStep::DocumentSetPrice, "document_set_price"),
        (WriteStep::DocumentPurchase, "document_purchase"),
        (WriteStep::TokenClaim, "token_claim"),
        (WriteStep::TokenMint, "token_mint"),
        (WriteStep::TokenBurn, "token_burn"),
        (WriteStep::TokenFreeze, "token_freeze"),
        (WriteStep::TokenUnfreeze, "token_unfreeze"),
        (
            WriteStep::TokenDestroyFrozenFunds,
            "token_destroy_frozen_funds",
        ),
        (WriteStep::TokenPause, "token_pause"),
        (WriteStep::TokenResume, "token_resume"),
        (WriteStep::TokenDirectPurchase, "token_direct_purchase"),
        (WriteStep::TokenSetPrice, "token_set_price"),
        (WriteStep::TokenTransfer, "token_transfer"),
        (WriteStep::TokenConfigUpdate, "token_config_update"),
        (WriteStep::DataContractCreate, "data_contract_create"),
        (WriteStep::DataContractUpdate, "data_contract_update"),
        (WriteStep::ContractFeeClaim, "contract_fee_claim"),
        (WriteStep::AppTransition, "app_transition"),
    ];

    for (step, name) in names {
        assert_eq!(step.name(), name);
    }
    let distinct: BTreeSet<_> = names.iter().map(|(_, name)| name).collect();
    assert_eq!(distinct.len(), names.len());
}

#[test]
fn should_have_no_step_for_a_call_that_holds_no_result_of_a_write() {
    let none = WriteEvidence::none();

    assert!(none.steps().is_empty());
    assert_eq!(none.wait_of(WriteStep::DocumentErase), None);
}

/// Every reason. The match stops compiling when a reason is added, until it is listed here.
fn every_absent_wait() -> Vec<AbsentWait> {
    let all = vec![
        AbsentWait::EarlierResultAdopted,
        AbsentWait::ProvedByLaterRead,
    ];
    for reason in &all {
        match reason {
            AbsentWait::EarlierResultAdopted | AbsentWait::ProvedByLaterRead => {}
        }
    }
    all
}

/// A reason is written as its name and its tag, and a host may read either: no two reasons
/// share one.
#[test]
fn should_give_each_absent_wait_a_name_and_a_tag_of_its_own() {
    let reasons = every_absent_wait();

    let names: BTreeSet<_> = reasons.iter().map(|reason| reason.name()).collect();
    let tags: BTreeSet<_> = reasons.iter().map(|reason| reason.tag()).collect();

    assert_eq!(names.len(), reasons.len(), "{names:?}");
    assert_eq!(tags.len(), reasons.len(), "{tags:?}");
    // What is written today, pinned: a reason keeps its name and its tag.
    assert_eq!(
        reasons
            .iter()
            .map(|reason| (reason.name(), reason.tag()))
            .collect::<Vec<_>>(),
        [("earlier_result_adopted", 0), ("proved_by_later_read", 1)]
    );
}
