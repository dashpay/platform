//! A refused batch is never sponsored: its signer owes the refusal. Check tx leaves the state of
//! a sponsored batch to the block only when its signer could pay for one, and validates it on the
//! first check and on every recheck when they could not.

use super::*;
use crate::execution::validation::state_transition::authorization::split_authorization_tests::sign;
use dpp::state_transition::split_form::RawStateTransition;

/// 0.1 Dash, more than any fee here: a signer who can always pay
const RICH: Credits = 10_000_000_000;

/// The versions that shipped with gas sponsorship, and the latest
fn versions() -> [u32; 3] {
    [14, 15, PlatformVersion::latest().protocol_version]
}

fn game_at(protocol_version: u32, user_gold: TokenAmount) -> Sponsorship {
    Sponsorship::build(
        PlatformVersion::get(protocol_version).expect("expected a known protocol version"),
        GasFeesPaidBy::ContractOwner,
        false,
        RICH,
        RICH,
        user_gold,
        None,
    )
}

/// Leaves the user holding `credits`
pub(super) fn set_user_credits(game: &Sponsorship, credits: Credits) {
    let (held, _) = game.committed_credits();
    let user = game.user.id().to_buffer();
    let block = BlockInfo::default();
    let version = game.platform_version;
    if held > credits {
        game.platform
            .drive
            .remove_from_identity_balance(user, held - credits, &block, true, None, version)
            .expect("expected to take credits");
    } else if held < credits {
        game.platform
            .drive
            .add_to_identity_balance(user, credits - held, &block, true, None, version)
            .expect("expected to give credits");
    }
}

/// What the block charges the user for refusing `transition`, the user holding enough
pub(super) fn cost_of_the_refusal(
    game: &Sponsorship,
    transition: &StateTransition,
    code: u32,
) -> Credits {
    set_user_credits(game, RICH);
    let tx = game.platform.drive.grove.start_transaction();
    let result = game.process(transition, &tx);
    assert_matches!(&result, PaidConsensusError { error, .. } if error.code() == code);
    total_fee(&result)
}

/// Check tx, on both levels, turns `transition` away with the error the block refuses it for
/// unless the user can be charged for that refusal: whatever it admits, the block charges. A
/// user who cannot pay the fee increase they chose is turned away for that first.
fn assert_admitted_only_if_the_refusal_is_paid(
    game: &Sponsorship,
    transition: &StateTransition,
    code: u32,
    fee_increase: UserFeeIncrease,
) {
    let cost = cost_of_the_refusal(game, transition, code);
    for credits in [
        cost / 80,
        cost / 2,
        cost - 1,
        cost,
        2 * cost,
        5 * cost,
        20 * cost,
        100 * cost,
        RICH,
    ] {
        set_user_credits(game, credits);
        for level in [FirstTimeCheck, Recheck] {
            let errors = game.check_tx_at(transition, level);
            if errors.is_empty() {
                let tx = game.platform.drive.grove.start_transaction();
                let result = game.process(transition, &tx);
                assert_matches!(
                    result,
                    PaidConsensusError { .. },
                    "{credits} credits, {level:?}"
                );
            } else {
                assert!(
                    errors == [code]
                        || (fee_increase > 0 && errors == [IDENTITY_INSUFFICIENT_BALANCE]),
                    "{credits} credits, {level:?}: {errors:?}"
                );
            }
            assert!(
                credits >= cost || !errors.is_empty(),
                "{credits}, {level:?}"
            );
            assert!(credits < RICH || errors.is_empty(), "{credits}, {level:?}");
        }
    }
}

async fn assert_failing_creations_are_admitted_only_if_paid(protocol_version: u32) {
    let game = game_at(protocol_version, CARD_COST - 1);
    for fee_increase in [0, 200] {
        let creation = game
            .card_creation_with_fee_increase(GasFeesPaidBy::ContractOwner, fee_increase)
            .await;
        assert_admitted_only_if_the_refusal_is_paid(
            &game,
            &creation,
            IDENTITY_DOES_NOT_HAVE_ENOUGH_TOKEN_BALANCE,
            fee_increase,
        );
    }
}

#[tokio::test]
async fn should_admit_a_failing_sponsored_creation_only_if_its_signer_can_pay_at_version_14() {
    assert_failing_creations_are_admitted_only_if_paid(14).await;
}

#[tokio::test]
async fn should_admit_a_failing_sponsored_creation_only_if_its_signer_can_pay_at_version_15() {
    assert_failing_creations_are_admitted_only_if_paid(15).await;
}

#[tokio::test]
async fn should_admit_a_failing_sponsored_creation_only_if_its_signer_can_pay_at_the_latest_version(
) {
    let latest = PlatformVersion::latest().protocol_version;
    assert_failing_creations_are_admitted_only_if_paid(latest).await;
}

/// The revision is judged by the transformer, not by the state validation that follows it
#[tokio::test]
async fn should_admit_a_failing_sponsored_replacement_only_if_its_signer_can_pay() {
    for protocol_version in versions() {
        let game = game_at(protocol_version, 15);
        game.give_the_user_game_tokens(5);
        let creation = game.card_creation(GasFeesPaidBy::ContractOwner).await;
        assert_matches!(
            game.process_and_commit(&creation),
            SuccessfulExecution { .. }
        );
        let replacement = game.card_replacement(3).await;
        assert_admitted_only_if_the_refusal_is_paid(
            &game,
            &replacement,
            INVALID_DOCUMENT_REVISION,
            0,
        );
    }
}

/// A deletion writes next to nothing, so its estimate leaves little beyond the refusal
#[tokio::test]
async fn should_admit_a_failing_sponsored_deletion_only_if_its_signer_can_pay() {
    for protocol_version in versions() {
        let game = Sponsorship::build_customized(
            PlatformVersion::get(protocol_version).unwrap(),
            GasFeesPaidBy::ContractOwner,
            false,
            RICH,
            RICH,
            15,
            None,
            |contract| {
                let card = contract.document_types_mut().get_mut("card").unwrap();
                let cost = card.document_deletion_token_cost().unwrap();
                card.set_document_deletion_token_cost(Some(DocumentActionTokenCost {
                    gas_fees_paid_by: GasFeesPaidBy::ContractOwner,
                    ..cost
                }));
                let payer: u8 = GasFeesPaidBy::ContractOwner.into();
                card.schema_mut()
                    .get_mut("tokenCost")
                    .unwrap()
                    .unwrap()
                    .get_mut("delete")
                    .unwrap()
                    .unwrap()
                    .set_value("gasFeesPaidBy", payer.into())
                    .unwrap();
            },
        );
        let creation = game.card_creation(GasFeesPaidBy::ContractOwner).await;
        assert_matches!(
            game.process_and_commit(&creation),
            SuccessfulExecution { .. }
        );
        // The user holds none of the token a deletion costs
        let payment = Sponsorship::game_token_payment(1, GasFeesPaidBy::ContractOwner);
        let deletion = game.card_deletion_paying(3, Some(payment)).await;
        assert_admitted_only_if_the_refusal_is_paid(
            &game,
            &deletion,
            IDENTITY_DOES_NOT_HAVE_ENOUGH_TOKEN_BALANCE,
            0,
        );
    }
}

/// What the signer holds decides how much is checked, never whether a valid batch is admitted,
/// nor the fee and gas reported for it
#[tokio::test]
async fn should_admit_a_valid_sponsored_creation_whatever_its_signer_holds() {
    for protocol_version in versions() {
        let game = game_at(protocol_version, 15);
        let creation = game.card_creation(GasFeesPaidBy::ContractOwner).await;
        for credits in [0, 1_000_000, 50_000_000, 500_000_000, RICH] {
            set_user_credits(&game, credits);
            for level in [FirstTimeCheck, Recheck] {
                assert_eq!(
                    game.check_tx_at(&creation, level),
                    Vec::<u32>::new(),
                    "{credits} credits, {level:?}, version {protocol_version}"
                );
            }
        }
    }
}

/// The total a `countOf` reads moves while a batch waits. A block judges it in its advanced
/// structure validation, so a recheck does too when the signer could not pay for the refusal,
/// whether they are under the fee minimum or over it
#[tokio::test]
async fn should_judge_a_property_constraints_total_again_on_recheck() {
    const PROPERTY_CONSTRAINT_VIOLATED: u32 = 10422;
    for protocol_version in versions() {
        let version = PlatformVersion::get(protocol_version).unwrap();
        let game = Sponsorship::build_customized(
            version,
            GasFeesPaidBy::ContractOwner,
            false,
            RICH,
            RICH,
            2 * CARD_COST,
            None,
            |contract| {
                let mut schema = contract
                    .document_type_for_name("card")
                    .unwrap()
                    .schema()
                    .clone();
                let Value::Array(indices) = schema.get_mut("indices").unwrap().unwrap() else {
                    panic!("expected the card's indices")
                };
                indices
                    .iter_mut()
                    .find(|index| index.get("name").unwrap() == Some(&"owner".into()))
                    .unwrap()
                    .insert("countable".into(), "countable".into())
                    .unwrap();
                schema
                    .insert(
                        "propertyConstraints".into(),
                        platform_value!({ "oneCardEach": {
                            "lessThanOrEqual": [{ "countOf": ["card", { "$ownerId": "$ownerId" }] }, 1]
                        } }),
                    )
                    .unwrap();
                contract
                    .set_document_schema("card", schema, true, &mut Vec::new(), version)
                    .unwrap();
            },
        );
        let waiting = game.card_creation(GasFeesPaidBy::ContractOwner).await;
        let balances = [0, 50_000_000, RICH];
        for credits in balances {
            set_user_credits(&game, credits);
            for level in [FirstTimeCheck, Recheck] {
                assert_eq!(game.check_tx_at(&waiting, level), Vec::<u32>::new());
            }
        }

        // Another card of the same user is created first, at the next nonce
        let card = game.contract.document_type_for_name("card").unwrap();
        let (mut other, entropy) = game.card_of(&game.user);
        other
            .set_id_for_creation(card, &entropy.0, 3, version)
            .unwrap();
        let other = BatchTransition::new_document_creation_transition_from_document(
            other,
            card,
            entropy.0,
            &game.user_key,
            3,
            0,
            Some(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
                payment_token_contract_id: None,
                token_contract_position: 0,
                minimum_token_cost: None,
                maximum_token_cost: Some(CARD_COST),
                gas_fees_paid_by: GasFeesPaidBy::ContractOwner,
            })),
            &game.user_signer,
            version,
            None,
        )
        .await
        .unwrap();
        assert_matches!(game.process_and_commit(&other), SuccessfulExecution { .. });

        let refused = vec![PROPERTY_CONSTRAINT_VIOLATED];
        for (credits, expected) in balances.into_iter().zip([refused.clone(), refused, vec![]]) {
            set_user_credits(&game, credits);
            assert_eq!(
                game.check_tx_at(&waiting, Recheck),
                expected,
                "{credits} credits, version {protocol_version}"
            );
        }
        let tx = game.platform.drive.grove.start_transaction();
        assert_matches!(
            game.process(&waiting, &tx),
            PaidConsensusError { error, .. } if error.code() == PROPERTY_CONSTRAINT_VIOLATED
        );
    }
}

/// The least the user can hold for check tx to leave the state of `failing` to the block
pub(super) fn least_credits_left_to_the_block(
    game: &Sponsorship,
    failing: &StateTransition,
    level: CheckTxLevel,
) -> Credits {
    let (mut refused, mut admitted) = (0, dash_to_credits!(0.2));
    set_user_credits(game, admitted);
    assert_eq!(game.check_tx_at(failing, level), Vec::<u32>::new());
    while admitted - refused > 1 {
        let middle = refused + (admitted - refused) / 2;
        set_user_credits(game, middle);
        if game.check_tx_at(failing, level).is_empty() {
            admitted = middle;
        } else {
            refused = middle;
        }
    }
    admitted
}

/// The game with an optional `rivals` list on its cards, `refersTo` naming what each element is
fn game_with_rivals(refers_to: Option<Value>) -> Sponsorship {
    let version = PlatformVersion::latest();
    Sponsorship::build_customized(
        version,
        GasFeesPaidBy::ContractOwner,
        false,
        dash_to_credits!(1),
        RICH,
        CARD_COST - 1,
        None,
        |contract| {
            let mut schema = contract
                .document_type_for_name("card")
                .unwrap()
                .schema()
                .clone();
            let properties = schema.get_mut("properties").unwrap().unwrap();
            let position = properties.as_map().unwrap().len() as u32;
            let mut rival = platform_value!({
                "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
                "contentMediaType": "application/x.dash.dpp.identifier"
            });
            if let Some(refers_to) = refers_to {
                rival.insert("refersTo".into(), refers_to).unwrap();
            }
            properties
                .insert(
                    "rivals".into(),
                    platform_value!({
                        "type": "array", "items": rival, "maxItems": 8, "position": position
                    }),
                )
                .unwrap();
            contract
                .set_document_schema("card", schema, true, &mut Vec::new(), version)
                .unwrap();
        },
    )
}

/// The reads of a reference found by its id are in no reservation, so the signer covers an
/// allowance for each reference the type lets a card carry, raised by their fee increase as
/// those reads would be
#[tokio::test]
async fn should_count_every_reference_a_document_may_carry_against_the_signer() {
    let games = [None, Some(platform_value!({"type": "identity"}))].map(game_with_rivals);
    for fee_increase in [0, 100] {
        let mut least = vec![];
        for game in &games {
            let failing = game
                .card_creation_with_fee_increase(GasFeesPaidBy::ContractOwner, fee_increase)
                .await;
            least.push(least_credits_left_to_the_block(
                game,
                &failing,
                FirstTimeCheck,
            ));
        }
        let allowance = 8
            * PlatformVersion::latest()
                .fee_version
                .document_reference
                .lookup_query_credits_reserved
            * (100 + u64::from(fee_increase))
            / 100;
        // The contract is a little longer with the declaration, and is read for a fee
        let difference = least[1] - least[0];
        assert!(
            difference >= allowance && difference < allowance + 200_000,
            "{fee_increase}: {least:?}"
        );
    }
}

/// A refusal is charged to the budget of the key that signed, so a budget short of it is no
/// more use than a balance short of it, on a recheck as on the first check
#[tokio::test]
async fn should_validate_the_state_of_a_sponsored_creation_its_keys_budget_could_not_cover() {
    for protocol_version in versions() {
        let refused = vec![IDENTITY_DOES_NOT_HAVE_ENOUGH_TOKEN_BALANCE];
        for (budget, gold, expected) in [
            (1, CARD_COST, vec![]),
            (1, CARD_COST - 1, refused),
            (RICH, CARD_COST - 1, vec![]),
        ] {
            let game = Sponsorship::build(
                PlatformVersion::get(protocol_version).unwrap(),
                GasFeesPaidBy::ContractOwner,
                false,
                RICH,
                RICH,
                gold,
                Some(budget),
            );
            let creation = game.card_creation(GasFeesPaidBy::ContractOwner).await;
            for level in [FirstTimeCheck, Recheck] {
                assert_eq!(
                    game.check_tx_at(&creation, level),
                    expected,
                    "budget {budget}, {gold} gold, {level:?}, version {protocol_version}"
                );
            }
        }
    }
}

#[tokio::test]
async fn should_validate_the_state_of_a_sponsored_creation_in_the_split_form() {
    let version = &TEST_PLATFORM_V8;
    let game = game_at(PlatformVersion::latest().protocol_version, CARD_COST - 1);
    let creation = game.card_creation(GasFeesPaidBy::ContractOwner).await;
    let cost = cost_of_the_refusal(
        &game,
        &creation,
        IDENTITY_DOES_NOT_HAVE_ENOUGH_TOKEN_BALANCE,
    );
    let signed = sign(creation, &game.user_signer, &game.user_key).await;
    let pair = RawStateTransition::split(&signed, None, version).unwrap();
    for (credits, admitted) in [(cost / 2, false), (cost - 1, false), (RICH, true)] {
        set_user_credits(&game, credits);
        for level in [FirstTimeCheck, Recheck] {
            let result = check(
                &game.platform,
                &pair.transaction,
                pair.witness.as_deref().unwrap(),
                level,
                version,
            )
            .unwrap();
            let codes: Vec<_> = result.errors.iter().map(|error| error.code()).collect();
            let expected = if admitted {
                vec![]
            } else {
                vec![IDENTITY_DOES_NOT_HAVE_ENOUGH_TOKEN_BALANCE]
            };
            assert_eq!(codes, expected, "{credits} credits, {level:?}");
        }
    }
}
