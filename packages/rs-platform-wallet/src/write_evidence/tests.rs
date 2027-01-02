use super::test_steps::every_write_step;
use super::test_waits::{full_wait, identity_with_balance, metadata, waited_at, EXECUTED_AT};
use super::*;
use dash_sdk::platform::transition::batch::VerifiedTransactionReceipt;
use dpp::state_transition::proof_result::StateTransitionProofOutcome;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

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

/// A write made of other writes lists their steps after one another, as the seed pool does
/// with one step per batch. Steps of one name all stay in the list, in the order they were
/// sent, and a lookup by name finds the first.
#[test]
fn should_list_the_steps_of_several_writes_of_one_kind_in_order() {
    let step_at = |height| StepEvidence {
        step: WriteStep::ShieldFromAssetLock,
        wait: StepWait::Waited(waited_at(metadata(height))),
    };
    let mut steps = Vec::new();
    for height in [50, 51, 52] {
        let batch =
            WriteEvidence::waited(WriteStep::ShieldFromAssetLock, waited_at(metadata(height)));
        steps.extend(batch.into_steps());
    }
    let run = WriteEvidence::new(steps);

    assert_eq!(
        run,
        WriteEvidence::new(vec![step_at(50), step_at(51), step_at(52)])
    );
    assert_eq!(
        run.wait_of(WriteStep::ShieldFromAssetLock),
        Some(&waited_at(metadata(50)))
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

/// A step is written by its name, which a host reads: no two steps share one, and a step
/// keeps the name it has. This holds every step there is, the identity credit writes'
/// included: [`every_write_step`] stops compiling when a step is added.
#[test]
fn should_give_each_write_step_a_name_of_its_own() {
    let steps = every_write_step();

    let names: BTreeSet<_> = steps.iter().map(|step| step.name()).collect();

    assert_eq!(names.len(), steps.len(), "{names:?}");
    // What is written today, pinned: a step keeps its name.
    assert_eq!(
        steps.iter().map(|step| step.name()).collect::<Vec<_>>(),
        [
            "identity_create",
            "identity_create_from_addresses",
            "identity_top_up",
            "identity_top_up_from_addresses",
            "identity_credit_transfer",
            "identity_credit_transfer_to_addresses",
            "identity_credit_withdrawal",
            "document_create",
            "document_replace",
            "document_delete",
            "document_erase",
            "document_transfer",
            "document_set_price",
            "document_purchase",
            "token_claim",
            "token_mint",
            "token_burn",
            "token_freeze",
            "token_unfreeze",
            "token_destroy_frozen_funds",
            "token_pause",
            "token_resume",
            "token_direct_purchase",
            "token_set_price",
            "token_transfer",
            "token_config_update",
            "data_contract_create",
            "data_contract_update",
            "contract_fee_claim",
            "app_transition",
            "identity_update",
            "identity_key_limits_update",
            "dpns_expiring_preorder_delete",
            "dpns_preorder",
            "dpns_domain",
            "dpns_name_delete",
            "dpns_name_tombstone",
            "contract_user_moderation",
            "masternode_vote",
            "fee_share_transfer",
            "fee_share_offer",
            "fee_share_offer_withdrawal",
            "fee_share_purchase",
            "address_funds_transfer",
            "address_credit_withdrawal",
            "address_funding_from_asset_lock",
            "shield",
            "shield_from_identity",
            "shielded_transfer",
            "unshield",
            "shielded_withdrawal",
            "identity_create_from_shielded_pool",
            "identity_top_up_from_shielded_pool",
            "shield_from_asset_lock",
            "token_purchase_from_shielded_pool",
            "token_shielded_transfer_with_shielded_fee",
            "token_unshield_with_shielded_fee",
            "token_shield",
            "token_direct_purchase_to_pool",
            "token_mint_to_pool",
            "token_shielded_transfer",
            "token_unshield",
            "token_burn_from_pool",
            "dashpay_contact_request",
            "dashpay_contact_info_create",
            "dashpay_contact_info_replace",
            "dashpay_profile_create",
            "dashpay_profile_replace",
            "dashpay_private_contact_request",
            "dashpay_key_exchange_contact_request",
            "key_exchange",
            "private_document_create",
        ]
    );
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
        AbsentWait::EffectProvedByLaterRead,
    ];
    for reason in &all {
        match reason {
            AbsentWait::EarlierResultAdopted
            | AbsentWait::ProvedByLaterRead
            | AbsentWait::EffectProvedByLaterRead => {}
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
        [
            ("earlier_result_adopted", 0),
            ("proved_by_later_read", 1),
            ("effect_proved_by_later_read", 2),
        ]
    );
}

/// The reason of a step this call sent, and that proved reads show landed, follows what
/// showed it, as a pending operation records it: only a proved block that holds the
/// transition itself gives the strong reason. Its effect recognised in proved state gives the
/// weaker one, which does not tell this call's transition from another that writes the same
/// state.
#[test]
fn should_give_the_strong_reason_only_to_a_transition_a_proved_block_holds() {
    for by in [LandedBy::Hash, LandedBy::Handler] {
        let reason = AbsentWait::of_sent_and_landed(by);
        // The match stops compiling when a way of landing is added, until it has a reason.
        let expected = match by {
            LandedBy::Hash => AbsentWait::ProvedByLaterRead,
            LandedBy::Handler => AbsentWait::EffectProvedByLaterRead,
        };
        assert_eq!(reason, expected, "{by:?}");
    }
    assert_ne!(
        AbsentWait::of_sent_and_landed(LandedBy::Hash),
        AbsentWait::of_sent_and_landed(LandedBy::Handler)
    );
}

/// Every `.rs` file under `directory` that is not a test file.
fn wallet_sources(directory: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).expect("the crate's sources are readable") {
        let path = entry.expect("a directory entry").path();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if path.is_dir() {
            if name != "tests" {
                wallet_sources(&path, found);
            }
        } else if name.ends_with(".rs") && name != "tests.rs" && !name.ends_with("_tests.rs") {
            found.push(path);
        }
    }
}

/// How often the code of `source` writes `name` as a whole word: not as a part of a longer
/// name, and not on a line that is a comment or a doc comment. A code line's trailing comment
/// counts, as the code before it does.
fn written_in_code(source: &str, name: &str) -> usize {
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    source
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .map(|line| {
            line.match_indices(name)
                .filter(|(at, _)| {
                    let before = line[..*at].chars().next_back();
                    let after = line[*at + name.len()..].chars().next();
                    !before.is_some_and(is_word) && !after.is_some_and(is_word)
                })
                .count()
        })
        .sum()
}

/// The names the table below follows through the wallet's code: the two reasons of a step this
/// call sent, and the one function that builds the strong one.
const GUARDED_NAMES: [&str; 3] = [
    "ProvedByLaterRead",
    "EffectProvedByLaterRead",
    "of_sent_and_landed",
];

/// Every place the wallet's code writes one of [`GUARDED_NAMES`], by file, with how often and
/// what stands there. For a reason a write names itself, that is what the proved read behind it
/// shows.
///
/// The strong reason is written in the reason's own file alone, where it is built from a
/// landing a proved block showed (`AbsentWait::of_sent_and_landed`): no write can claim it by
/// naming it. The function is called by the code that holds such a landing. The weaker reason
/// is named by the writes whose read shows the effect and no more.
///
/// A use that is added, moved or removed fails the test below until this table has a row for
/// it. Classify by how success was proved, not by which write it is, and in doubt take the
/// weaker reason.
///
/// The names are matched bare, as whole words, so the way a file imports them does not matter:
/// a path, an alias of the type, a glob import, a `use` of the variant (which is a use, and
/// needs a row) and a call split over lines all write the name. Only a macro that puts a name
/// together from pieces would write it nowhere, and the wallet has none.
const WHERE_THE_GUARDED_NAMES_ARE_WRITTEN: &[(&str, &str, usize, &str)] = &[
    (
        "write_evidence.rs",
        "ProvedByLaterRead",
        4,
        "the reason's owner: the variant, its name, its tag, and the mapping from a landing a \
         proved block showed",
    ),
    (
        "write_evidence.rs",
        "EffectProvedByLaterRead",
        4,
        "the reason's owner: the variant, its name, its tag, and the mapping from a landing \
         recognised in proved state",
    ),
    (
        "write_evidence.rs",
        "of_sent_and_landed",
        1,
        "the function itself",
    ),
    (
        "wallet/identity/network/credit_spend.rs",
        "of_sent_and_landed",
        1,
        "the spends sent as a pending operation (an identity's credit transfers to an identity \
         and to Platform addresses, its withdrawal and its shield, a transfer, a withdrawal and a \
         shield from Platform addresses, a shield from an asset lock): given what the record keeps \
         of the landing",
    ),
    (
        "wallet/platform_wallet/identity_registration.rs",
        "of_sent_and_landed",
        1,
        "a registration paid by an asset lock, a pending operation: given what the record keeps \
         of the landing",
    ),
    (
        "wallet/identity/network/app_transition.rs",
        "of_sent_and_landed",
        1,
        "an app transition, confirmed without a wait result only by a lookup of its own bytes: \
         a proved block holds exactly them with result code 0, so it gives the landing a block \
         showed",
    ),
    (
        "wallet/identity/network/invitation.rs",
        "EffectProvedByLaterRead",
        1,
        "a claim refused after a submission of this call whose result is not known: a proved \
         read finds an identity with the submitted keys at the invitation's id, and an earlier \
         call's claim would leave the same identity",
    ),
    (
        "wallet/shielded/operations.rs",
        "EffectProvedByLaterRead",
        1,
        "an identity create paid from the shielded pool whose wait returned nothing: proved \
         reads find an identity with the submitted keys at the id the spent notes derive, and \
         another device spending the same notes for the same keys would leave the same one",
    ),
    (
        "wallet/platform_wallet/shield_from_asset_lock/send.rs",
        "EffectProvedByLaterRead",
        1,
        "a wallet drain whose shield was sent and did not execute: a proved read shows its lock \
         consumed, by something else than what this call sent",
    ),
];

/// The wallet's code writes the two reasons and the function that builds the strong one where
/// the table says, as often as it says, and nowhere else.
#[test]
fn should_write_the_sent_and_proved_reasons_only_where_the_table_says() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut sources = Vec::new();
    wallet_sources(&root, &mut sources);
    assert!(sources.len() > 100, "the wallet's sources were found");

    let mut found = Vec::new();
    for path in sources {
        let source = fs::read_to_string(&path).expect("a source file is readable");
        let file = path
            .strip_prefix(&root)
            .expect("a file under the sources")
            .to_string_lossy()
            .replace('\\', "/");
        for name in GUARDED_NAMES {
            let uses = written_in_code(&source, name);
            if uses > 0 {
                found.push((file.clone(), name, uses));
            }
        }
    }
    found.sort();
    let mut expected: Vec<(String, &str, usize)> = WHERE_THE_GUARDED_NAMES_ARE_WRITTEN
        .iter()
        .map(|(file, name, uses, _)| (file.to_string(), *name, *uses))
        .collect();
    expected.sort();
    assert_eq!(found, expected);
}

/// A name is counted bare and whole, whatever stands around it: behind a path, behind an alias,
/// imported, or alone on a line of a call split over several. A longer name that ends with it
/// and a comment are not it.
#[test]
fn should_count_a_guarded_name_however_it_is_imported() {
    let counted = |source: &str| written_in_code(source, "ProvedByLaterRead");

    assert_eq!(counted("AbsentWait::ProvedByLaterRead"), 1);
    assert_eq!(counted("use crate::AbsentWait::ProvedByLaterRead;"), 1);
    assert_eq!(
        counted("use crate::AbsentWait::{ProvedByLaterRead as Strong};"),
        1
    );
    assert_eq!(counted("    reason = ProvedByLaterRead;"), 1);
    assert_eq!(
        counted("Reason::ProvedByLaterRead => ProvedByLaterRead,"),
        2
    );
    assert_eq!(
        counted("let reason = Reason::\n    ProvedByLaterRead\n;"),
        1
    );
    assert_eq!(counted("code(); // ProvedByLaterRead"), 1);

    assert_eq!(counted("AbsentWait::EffectProvedByLaterRead"), 0);
    assert_eq!(counted("ProvedByLaterReads"), 0);
    assert_eq!(counted("    /// [`AbsentWait::ProvedByLaterRead`]"), 0);
    assert_eq!(counted("// ProvedByLaterRead"), 0);
    assert_eq!(
        written_in_code(
            "AbsentWait::of_sent_and_landed(\n    by,\n)",
            "of_sent_and_landed"
        ),
        1
    );
}
