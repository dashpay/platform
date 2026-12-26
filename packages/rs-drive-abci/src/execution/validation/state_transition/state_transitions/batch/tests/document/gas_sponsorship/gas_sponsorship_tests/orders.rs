use super::*;
use crate::execution::engine::order_rules::tests;
use crate::execution::validation::state_transition::processor::v1::tests::{
    sender, transfer, Sender,
};
use dpp::balances::credits::SignedCredits;
use dpp::dashcore::hashes::Hash;
use dpp::dashcore::{BlockHash, ChainLock};
use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy::ContractOwner;
use std::ops::Range;

const RICH: Credits = 100_000_000_000;

/// A game whose owner pays the gas, on a platform that can pick for an order.
fn sponsored_game() -> Sponsorship {
    game_that_offers(ContractOwner, RICH)
}

fn game_that_offers(offer: GasFeesPaidBy, owner_credits: Credits) -> Sponsorship {
    let mut game = Sponsorship::new(offer, owner_credits, 0, 15);
    game.platform
        .core_rpc
        .expect_get_best_chain_lock()
        .returning(|| {
            Ok(ChainLock {
                block_height: 1,
                block_hash: BlockHash::all_zeros(),
                signature: [0; 96].into(),
            })
        });
    game
}

/// Card creations of so many other users, each with these credits, that the owner is to pay for.
async fn strangers(game: &mut Sponsorship, seeds: Range<u64>, credits: Credits) -> Vec<Vec<u8>> {
    let mut creations = Vec::new();
    for seed in seeds {
        let stranger = sender(&mut game.platform, seed * 10, credits);
        let creation = game.card_creation_by(
            &stranger.identity,
            &stranger.critical_key,
            &stranger.signer,
            Some(ContractOwner),
        );
        creations.push(creation.await.serialize_to_bytes().unwrap());
    }
    creations
}

/// The same game once more, as a contract of another owner.
fn turn_to_another_contract(game: &mut Sponsorship, seed: u64) {
    let owner = sender(&mut game.platform, seed, RICH).identity;
    game.contract.set_id(Identifier::from([seed as u8; 32]));
    game.contract.set_owner_id(owner.id());
    let inserted = game.platform.drive.insert_contract(
        &game.contract,
        BlockInfo::default(),
        true,
        None,
        game.platform_version,
    );
    inserted.unwrap();
}

fn picks(game: &Sponsorship, offered: &[Vec<u8>], left_out: &[Vec<u8>]) -> Vec<bool> {
    tests::picks(&game.platform, offered, &[], left_out)
}

fn count(picks: &[bool]) -> usize {
    picks.iter().filter(|taken| **taken).count()
}

async fn payments(from: &Sender, to: Identifier, nonces: Range<u64>) -> Vec<Vec<u8>> {
    let (key, id) = (&from.transfer_key, from.identity.id());
    let mut payments = Vec::new();
    for nonce in nonces {
        let payment = transfer(id, to, 1_000_000, nonce, key.id(), &from.signer, key);
        payments.push(payment.await.serialize_to_bytes().unwrap());
    }
    payments
}

#[tokio::test]
async fn should_order_few_transitions_of_one_sponsor_whose_signers_cannot_pay_for_a_refusal() {
    let mut game = sponsored_game();
    let poor = strangers(&mut game, 10..20, 0).await;
    assert_eq!(count(&picks(&game, &poor, &[])), 8);
    let rich = strangers(&mut game, 20..30, RICH).await;
    assert_eq!(count(&picks(&game, &rich, &[])), 10);
}

/// A stranger without credits stores nothing at its own cost.
#[tokio::test]
async fn should_order_several_transitions_of_one_signer_that_a_sponsor_pays_for() {
    let mut game = sponsored_game();
    let stranger = sender(&mut game.platform, 100, 0);
    let mut offered = Vec::new();
    for nonce in 2..12 {
        let mut creation = game
            .card_creation_by(
                &stranger.identity,
                &stranger.critical_key,
                &stranger.signer,
                Some(ContractOwner),
            )
            .await;
        // Nobody looks at the signature here.
        let StateTransition::Batch(batch) = &mut creation else {
            panic!("a batch");
        };
        batch.set_identity_contract_nonce(nonce);
        offered.push(creation.serialize_to_bytes().unwrap());
    }
    assert_eq!(count(&picks(&game, &offered, &[])), 8);
}

#[tokio::test]
async fn should_not_let_refused_strangers_shut_out_a_sponsor() {
    let mut game = sponsored_game();
    let refused = strangers(&mut game, 10..16, 0).await;
    let by_owner = game.card_creation_by_the_contract_owner(ContractOwner);
    let mut offered = vec![by_owner.await.serialize_to_bytes().unwrap()];
    offered.extend(strangers(&mut game, 20..23, RICH).await);
    assert_eq!(
        picks(&game, &offered, &refused),
        [true; 4],
        "the owner and signers who can pay for a refusal have nothing to do with it"
    );
    let poor = strangers(&mut game, 30..34, 0).await;
    assert_eq!(count(&picks(&game, &poor, &refused)), 1);
}

#[tokio::test]
async fn should_limit_what_all_sponsors_together_pay_for_in_an_order() {
    let mut game = sponsored_game();
    let mut offered = Vec::new();
    for seed in [201, 211, 221, 231] {
        turn_to_another_contract(&mut game, seed);
        offered.extend(strangers(&mut game, seed..seed + 8, 0).await);
    }
    let taken = count(&picks(&game, &offered, &[]));
    assert!((1..=8).contains(&taken), "{taken} of {}", offered.len());
}

#[tokio::test]
async fn should_not_take_room_from_transitions_that_somebody_can_pay_for() {
    let mut game = sponsored_game();
    let payer = sender(&mut game.platform, 500, 10 * RICH);
    let funded = payments(&payer, game.contract_owner.id(), 1..260).await;
    let room = count(&picks(&game, &funded, &[]));
    assert!(room < funded.len(), "they do not fill an order");
    let poor = strangers(&mut game, 10..18, 0).await;
    let offered = [poor.clone(), funded].concat();
    let taken = picks(&game, &offered, &[]);
    assert_eq!(count(&taken[poor.len()..]), room);
}

#[tokio::test]
async fn should_leave_room_for_others_beside_one_who_sends_many() {
    let mut game = sponsored_game();
    let payer = sender(&mut game.platform, 500, 10 * RICH);
    let many = payments(&payer, game.contract_owner.id(), 1..260).await;
    let room = count(&picks(&game, &many, &[]));
    assert!(room < many.len(), "they fill an order alone");
    let others = strangers(&mut game, 10..20, RICH).await;
    let offered = [many.clone(), others].concat();
    let taken = picks(&game, &offered, &[]);
    assert_eq!(count(&taken[many.len()..]), 10);
    assert!(
        count(&taken[..many.len()]) > room / 2,
        "and nothing is wasted"
    );
}

#[tokio::test]
async fn should_tell_transitions_that_nobody_might_pay_for_from_others() {
    let mut game = sponsored_game();
    let poor = strangers(&mut game, 10..11, 0).await;
    let rich = strangers(&mut game, 20..21, RICH).await;
    let payer = sender(&mut game.platform, 500, 10 * RICH);
    let payment = payments(&payer, game.contract_owner.id(), 1..2).await;
    let is_unfunded = |one: &[Vec<u8>]| game.platform.is_unfunded(&one[0], &[]).unwrap();
    assert!(is_unfunded(&poor));
    assert!(!is_unfunded(&rich) && !is_unfunded(&payment));
}

/// Somebody with these credits and enough gold for all its cards.
fn player(game: &mut Sponsorship, seed: u64, credits: Credits) -> Sender {
    let player = sender(&mut game.platform, seed, credits);
    let gold = game.gold_token_id;
    add_tokens_to_identity(&game.platform, gold, player.identity.id(), 1000);
    player
}

/// Cards of one user with so much of a fee increase, each with a nonce of its own.
async fn cards(
    game: &Sponsorship,
    user: &Sender,
    increase: u16,
    count: u64,
    asks: GasFeesPaidBy,
) -> Vec<Vec<u8>> {
    let card = game.contract.document_type_for_name("card").unwrap();
    let mut cards = Vec::new();
    for nonce in 1..=count {
        let (mut document, entropy) = game.card_of(&user.identity);
        document
            .set_id_for_creation(card, &entropy.0, nonce, game.platform_version)
            .unwrap();
        let creation = BatchTransition::new_document_creation_transition_from_document(
            document,
            card,
            entropy.0,
            &user.critical_key,
            nonce,
            increase,
            Some(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
                payment_token_contract_id: None,
                token_contract_position: 0,
                minimum_token_cost: None,
                maximum_token_cost: Some(CARD_COST),
                gas_fees_paid_by: asks,
            })),
            &user.signer,
            game.platform_version,
            None,
        );
        cards.push(creation.await.unwrap().serialize_to_bytes().unwrap());
    }
    cards
}

/// Gives an identity the least credits with which `check_tx` lets something pass.
fn give_just_enough(game: &Sponsorship, id: Identifier, one: &[u8]) {
    let state = game.platform.state.load();
    let platform = PlatformRef {
        drive: &game.platform.drive,
        state: &state,
        config: &game.platform.config,
        core_rpc: &game.platform.core_rpc,
    };
    let mut credits = 0;
    loop {
        let checked = game
            .platform
            .check_tx(one, FirstTimeCheck, &platform, game.platform_version)
            .unwrap();
        let Some(error) = checked.errors.first() else {
            return;
        };
        let ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(error)) = error
        else {
            panic!("{error}");
        };
        let missing = error.required_balance() - credits;
        change_balance(game, id, missing as SignedCredits);
        credits += missing;
    }
}

fn change_balance(game: &Sponsorship, id: Identifier, change: SignedCredits) {
    let (drive, block) = (&game.platform.drive, BlockInfo::default());
    let (id, amount) = (id.to_buffer(), change.unsigned_abs());
    let changed = match change > 0 {
        true => {
            drive.add_to_identity_balance(id, amount, &block, true, None, game.platform_version)
        }
        false => drive.remove_from_identity_balance(
            id,
            amount,
            &block,
            true,
            None,
            game.platform_version,
        ),
    };
    changed.unwrap();
}

/// A block bills some more than `check_tx` asked for, so none of these runs.
#[tokio::test]
async fn should_order_few_of_signers_who_have_just_enough() {
    for (asks, increase) in [(GasFeesPaidBy::DocumentOwner, 0), (ContractOwner, 1_000)] {
        let mut game = sponsored_game();
        let mut offered = Vec::new();
        for seed in 1000..1020 {
            let user = player(&mut game, seed * 10, 0);
            let card = cards(&game, &user, increase, 1, asks).await;
            give_just_enough(&game, user.identity.id(), &card[0]);
            offered.extend(card);
        }
        let (taken, _) = tests::order_and_run(&game.platform, &offered, 0);
        assert!((1..=8).contains(&taken), "{taken}");
    }
}

#[tokio::test]
async fn should_order_no_more_of_a_sponsored_signer_than_it_can_pay_the_increase_of() {
    for (increase, credits) in [(200, 244_600_000), (5_000, 6_112_100_000)] {
        let mut game = sponsored_game();
        let user = player(&mut game, 777, credits);
        let cards = cards(&game, &user, increase, 20, ContractOwner).await;
        assert_eq!(tests::order_and_run(&game.platform, &cards, 0).0, 1);
    }
}

#[tokio::test]
async fn should_take_nobody_for_a_sponsor_who_offers_nothing() {
    for asks in [
        GasFeesPaidBy::DocumentOwner,
        GasFeesPaidBy::PreferContractOwner,
    ] {
        let mut game = game_that_offers(GasFeesPaidBy::DocumentOwner, 1_000_000_000);
        let user = player(&mut game, 777, 700_000_000);
        let mut offered = cards(&game, &user, 0, 20, asks).await;
        assert_eq!(tests::order_and_run(&game.platform, &offered, 0), (2, 0));

        // The owner has credits for its own card, which nobody else can take from it.
        let owner = Sender {
            identity: game.contract_owner.clone(),
            signer: game.contract_owner_signer.clone(),
            critical_key: game.contract_owner_key.clone(),
            transfer_key: game.contract_owner_key.clone(),
        };
        offered.truncate(1);
        for seed in 1000..1004 {
            let stranger = player(&mut game, seed * 10, RICH);
            offered.extend(cards(&game, &stranger, 0, 1, asks).await);
        }
        offered.extend(cards(&game, &owner, 0, 1, GasFeesPaidBy::DocumentOwner).await);
        assert_eq!(tests::order_and_run(&game.platform, &offered, 0), (6, 0));
    }
}

/// `check_tx` let them pass before the last block, which took the credits of the sponsor.
#[tokio::test]
async fn should_order_nothing_that_insists_on_a_sponsor_without_credits() {
    let mut game = sponsored_game();
    let mut offered = Vec::new();
    for seed in 1000..1020 {
        let user = player(&mut game, seed * 10, 0);
        offered.extend(cards(&game, &user, 0, 1, ContractOwner).await);
    }
    let priced = tests::checked(&game.platform, &offered);
    assert_eq!(priced.len(), offered.len());
    let (sponsor, rest) = (game.contract_owner.id(), 1000);
    change_balance(&game, sponsor, -((RICH - rest) as SignedCredits));
    assert_eq!(tests::run_priced(&game.platform, &priced, 0), (0, 0));
}
