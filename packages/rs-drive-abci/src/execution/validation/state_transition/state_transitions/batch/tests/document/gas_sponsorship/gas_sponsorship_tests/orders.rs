use super::*;
use crate::execution::engine::order_rules::tests;
use crate::execution::validation::state_transition::processor::v1::tests::{
    sender, transfer, Sender,
};
use dpp::dashcore::hashes::Hash;
use dpp::dashcore::{BlockHash, ChainLock};
use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy::ContractOwner;
use std::ops::Range;

const RICH: Credits = 100_000_000_000;

/// A game whose owner pays the gas, on a platform that can pick for an order.
fn sponsored_game() -> Sponsorship {
    let mut game = Sponsorship::new(ContractOwner, RICH, 0, 15);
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
