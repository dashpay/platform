use super::*;
use crate::execution::engine::order_rules::{tests, EarlierOrders, Standing};
use crate::execution::validation::state_transition::processor::v1::tests::{
    sender, transfer, Sender,
};
use dpp::balances::credits::SignedCredits;
use dpp::dashcore::hashes::Hash;
use dpp::dashcore::{BlockHash, ChainLock};
use dpp::data_contract::document_type::methods::DocumentTypeBasicMethods;
use dpp::data_contract::document_type::DocumentType;
use dpp::identity::SecurityLevel;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::BatchTransitionV1;
use dpp::tokens::calculate_token_id;
use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy::ContractOwner;
use dpp::util::hash::hash_single;
use std::collections::BTreeSet;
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
        let stranger = player(game, seed * 10, credits);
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
    game.gold_token_id = calculate_token_id(game.contract.id().as_bytes(), 0).into();
}

fn picks(game: &Sponsorship, offered: &[Vec<u8>], left_out: &[Vec<u8>]) -> Vec<bool> {
    for one in offered.iter().chain(left_out) {
        assert_eq!(tests::check(&game.platform, one, false).0, 0);
    }
    tests::picks(&game.platform, offered, &[], left_out)
}

/// The same where some have nonces that are too high as long as nothing runs.
fn room_for(game: &Sponsorship, offered: &[Vec<u8>]) -> Vec<bool> {
    tests::picks(&game.platform, offered, &[], &[])
}

/// How many of these the share of an order holds that goes to those whom nobody might pay for.
fn share(game: &Sponsorship, one: &[u8]) -> usize {
    let share = tests::cost_limit() / 8 / tests::run_cost(&game.platform, one).with_later_blocks();
    assert_eq!(share, 2, "of cards with their references");
    share as usize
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
    assert_eq!(count(&picks(&game, &poor, &[])), share(&game, &poor[0]));
    let rich = strangers(&mut game, 20..30, RICH).await;
    assert_eq!(count(&picks(&game, &rich, &[])), 10);
}

/// A stranger without credits stores nothing at its own cost.
#[tokio::test]
async fn should_order_several_transitions_of_one_signer_that_a_sponsor_pays_for() {
    let mut game = sponsored_game();
    let stranger = player(&mut game, 100, 0);
    let offered = cards(&game, &stranger, 0, 10, ContractOwner).await;
    let share = share(&game, &offered[0]);
    assert_eq!(count(&picks(&game, &offered, &[])), share);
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
    let share = share(&game, &poor[0]);
    assert_eq!(count(&picks(&game, &poor, &refused)), share.min(4));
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
    let mut funded = Vec::new();
    for seed in 500..510 {
        let payer = sender(&mut game.platform, seed * 10, RICH);
        funded.extend(payments(&payer, game.contract_owner.id(), 1..25).await);
    }
    let room = count(&room_for(&game, &funded));
    assert!(room < funded.len(), "they do not fill an order");
    let poor = strangers(&mut game, 10..18, 0).await;
    let offered = [poor.clone(), funded].concat();
    let taken = room_for(&game, &offered);
    assert_eq!(count(&taken[poor.len()..]), room);
}

#[tokio::test]
async fn should_leave_room_for_others_beside_one_who_sends_many() {
    let mut game = sponsored_game();
    let payer = sender(&mut game.platform, 500, 10 * RICH);
    let many = payments(&payer, game.contract_owner.id(), 1..260).await;
    let room = count(&room_for(&game, &many));
    assert!(room < many.len(), "they fill an order alone");
    let others = strangers(&mut game, 10..20, RICH).await;
    let offered = [many.clone(), others].concat();
    let taken = room_for(&game, &offered);
    assert_eq!(count(&taken[many.len()..]), 10);
    assert!(
        count(&taken[..many.len()]) > room / 3,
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
    let standing = |one: &[Vec<u8>]| tests::standing(&game.platform, &one[0]);
    assert_eq!(standing(&poor), Standing::Doubtful);
    assert_eq!(standing(&rich), Standing::Funded);
    assert_eq!(standing(&payment), Standing::Funded);
}

/// Most documents are not long.
#[tokio::test]
async fn should_run_a_sponsored_document_of_a_signer_without_credits() {
    let mut game = sponsored_game();
    let poor = strangers(&mut game, 10..11, 0).await;
    assert_eq!(tests::order_and_run(&game.platform, &poor, 0), (1, 0));
}

/// A sponsor pays when all goes well, and nobody for a refusal. That is worth no more than a small
/// part of an order, so one that takes longer needs a signer who could pay for it.
#[tokio::test]
async fn should_refuse_what_takes_long_of_a_sponsored_signer_who_cannot_pay_for_a_refusal() {
    let mut game = sponsored_game();
    let poor = strangers(&mut game, 10..11, 0).await;
    let rich = strangers(&mut game, 20..21, RICH).await;
    let version = PlatformVersion::latest();
    let standing_of_long = |one: &[u8]| {
        assert_eq!(tests::check(&game.platform, one, false).0, 0);
        let mut bill = (*game.platform.bills.get(&hash_single(one)).unwrap()).clone();
        bill.is_long = true;
        let standing = game.platform.standing(one, Some(bill), version);
        standing.unwrap()
    };
    let signer = tests::decoded(&poor[0]).owner_id().unwrap();
    let Standing::Refused(Some(missing)) = standing_of_long(&poor[0]) else {
        panic!("nobody might pay for it");
    };
    assert_eq!((missing.payer, missing.balance), (signer.to_buffer(), 0));
    assert_eq!(standing_of_long(&rich[0]), Standing::Long);
    // Nor if it is the sponsor who has too little.
    let sponsor = game.contract_owner.id();
    change_balance(&game, sponsor, -((RICH - 1000) as SignedCredits));
    let bill = game.platform.bills.get(&hash_single(&rich[0])).unwrap();
    let standing = game
        .platform
        .standing(&rich[0], Some((*bill).clone()), version);
    let Standing::Refused(Some(missing)) = standing.unwrap() else {
        panic!("nobody might pay for it");
    };
    assert_eq!(
        (missing.payer, missing.balance),
        (sponsor.to_buffer(), 1000)
    );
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

/// Gives an identity hardly more than the least credits with which `check_tx` lets something pass.
/// The estimate moves by some hundred credits with what is cached.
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
            return change_balance(game, id, 10_000);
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
    for increase in [200, 5_000] {
        let mut game = sponsored_game();
        let user = player(&mut game, 777, 0);
        let cards = cards(&game, &user, increase, 20, ContractOwner).await;
        give_just_enough(&game, user.identity.id(), &cards[0]);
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
    for card in &offered {
        assert_eq!(tests::check(&game.platform, card, false).0, 0);
    }
    let (sponsor, rest) = (game.contract_owner.id(), 1000);
    change_balance(&game, sponsor, -((RICH - rest) as SignedCredits));
    assert_eq!(tests::run_checked(&game.platform, &offered, 0), (0, 0));
}

/// It costs nothing to send many that nobody pays for, and nobody may keep others out that way.
#[tokio::test]
async fn should_order_the_first_doubtful_transition_of_everybody_first() {
    let mut game = sponsored_game();
    let user = player(&mut game, 1000, 0);
    let mut offered = cards(&game, &user, 0, 20, ContractOwner).await;
    let others = share(&game, &offered[0]) - 1;
    offered.extend(strangers(&mut game, 10..10 + others as u64, 0).await);
    let taken = picks(&game, &offered, &[]);
    assert_eq!((count(&taken[..20]), count(&taken[20..])), (1, others));
}

/// The one of them that has more to send gets no second turn before the others had their first.
#[tokio::test]
async fn should_order_one_of_each_who_sends_many_that_nobody_might_pay_for() {
    let mut game = sponsored_game();
    let mut offered = Vec::new();
    for seed in 1000..1004 {
        let user = player(&mut game, seed * 10, 0);
        offered.extend(cards(&game, &user, 0, 20, ContractOwner).await);
    }
    let share = share(&game, &offered[0]);
    let taken = picks(&game, &offered, &[]);
    let of_users: Vec<_> = taken.chunks(20).map(count).collect();
    assert_eq!(count(&taken), share);
    assert!(
        share <= 4 && of_users.iter().all(|count| *count <= 1),
        "{of_users:?}"
    );
}

/// A refusal costs what was read before it, and a type can have many references. So whoever could
/// pay for the bytes of a card cannot pay for its refusal.
#[tokio::test]
async fn should_order_few_of_strangers_with_some_credits() {
    let mut game = sponsored_game();
    let strangers = strangers(&mut game, 10..30, 100_000_000).await;
    let share = share(&game, &strangers[0]);
    assert_eq!(count(&picks(&game, &strangers, &[])), share);
}

#[tokio::test]
async fn should_put_behind_all_others_what_a_signer_has_just_enough_for() {
    let mut game = sponsored_game();
    let user = player(&mut game, 777, 0);
    let card = cards(&game, &user, 0, 1, GasFeesPaidBy::DocumentOwner).await;
    give_just_enough(&game, user.identity.id(), &card[0]);
    for is_again in [false, true] {
        let checked = tests::check(&game.platform, &card[0], is_again);
        assert_eq!(checked, (0, i64::MIN));
    }
    // A block may bill a query for each document beyond the estimate.
    let fees = &game.platform_version.fee_version.document_reference;
    let query = fees.lookup_query_credits_reserved;
    let cost = tests::cost(&game.platform, &card[0]);
    assert!(cost >= tests::estimate(&game.platform, &card[0]) + query);
    let id = user.identity.id().to_buffer();
    let drive = &game.platform.drive;
    let balance = drive.fetch_identity_balance(id, None, game.platform_version);
    let missing = cost - balance.unwrap().unwrap();
    change_balance(&game, user.identity.id(), missing as SignedCredits - 1);
    assert_eq!(tests::check(&game.platform, &card[0], true), (0, i64::MIN));
    change_balance(&game, user.identity.id(), 1);
    assert_eq!(tests::check(&game.platform, &card[0], true), (0, 0));
    assert_eq!(tests::order_and_run(&game.platform, &card, 0), (1, 0));
}

/// A sponsor pays for all but a part of the increase, however large that is.
#[tokio::test]
async fn should_order_no_more_than_a_sponsor_can_pay_for_whatever_the_increase_is() {
    let mut game = game_that_offers(ContractOwner, 400_000_000);
    let mut offered = Vec::new();
    for seed in 1000..1004 {
        let user = player(&mut game, seed * 10, RICH);
        offered.extend(cards(&game, &user, 1_000, 1, ContractOwner).await);
    }
    let (taken, unpaid) = tests::order_and_run(&game.platform, &offered, 0);
    assert_eq!((taken, unpaid), (1, 0));
}

/// Which of these transitions go into an order with room for so many.
fn choose(game: &Sponsorship, count: usize, waiting: &[Vec<u8>], open: &[&[u8]]) -> Vec<usize> {
    let room = tests::Few {
        count,
        is_late: false,
    };
    let earlier = EarlierOrders {
        open,
        left_out: &[],
    };
    let waiting: Vec<_> = waiting.iter().map(Vec::as_slice).collect();
    tests::choose(&game.platform, room, &waiting, earlier)
}

/// The sponsor pays when all goes well, and the signer has credits for one refusal.
#[tokio::test]
async fn should_put_last_what_a_signer_has_no_credits_left_for() {
    let mut game = sponsored_game();
    let rich = player(&mut game, 100, RICH);
    let one = cards(&game, &rich, 0, 1, GasFeesPaidBy::DocumentOwner).await;
    let cost = tests::cost(&game.platform, &one[0]);
    let user = player(&mut game, 777, cost * 3 / 2);
    let mut offered = cards(&game, &user, 0, 2, ContractOwner).await;
    offered.extend(payments(&rich, game.contract_owner.id(), 1..2).await);
    for one in &offered {
        assert_eq!(tests::check(&game.platform, one, false), (0, 0));
    }
    assert_eq!(choose(&game, 2, &offered, &[]), [0, 2]);
    assert_eq!(choose(&game, 3, &offered, &[]), [0, 1, 2]);
}

/// Nobody can take all the turns with a contract of its own and many signers.
#[tokio::test]
async fn should_let_sponsors_take_turns() {
    let mut game = sponsored_game();
    let mut offered = strangers(&mut game, 10..13, 0).await;
    turn_to_another_contract(&mut game, 201);
    offered.extend(strangers(&mut game, 30..31, 0).await);
    for one in &offered {
        assert_eq!(tests::check(&game.platform, one, false), (0, i64::MIN));
    }
    let parties = offered.iter().map(|one| game.platform.party(one, &[]));
    let parties: Vec<_> = parties.map(Result::unwrap).collect();
    let payers: BTreeSet<_> = parties.iter().map(|party| party.payer).collect();
    let signers: BTreeSet<_> = parties.iter().map(|party| party.signer).collect();
    assert_eq!((payers.len(), signers.len()), (2, 4));
    assert_eq!(choose(&game, 2, &offered, &[]), [0, 3]);
}

/// The next proposer may know nothing of an open transition that a sponsor pays for.
#[tokio::test]
async fn should_put_a_sponsor_last_that_may_have_paid_already() {
    let mut game = sponsored_game();
    let open = strangers(&mut game, 10..11, RICH).await;
    let mut offered = strangers(&mut game, 20..21, RICH).await;
    let other = sender(&mut game.platform, 500, RICH);
    offered.extend(payments(&other, game.user.id(), 1..2).await);
    for one in &offered {
        assert_eq!(tests::check(&game.platform, one, false), (0, 0));
    }
    assert_eq!(choose(&game, 1, &offered, &[&open[0]]), [1]);
    assert_eq!(tests::check(&game.platform, &open[0], false), (0, 0));
    assert_eq!(choose(&game, 1, &offered, &[&open[0]]), [0]);
}

/// A sponsor needs the price of the seed of each card that it pays for once, too.
#[tokio::test]
async fn should_need_the_price_of_each_seed_that_a_sponsor_pays_for_once() {
    let version = PlatformVersion::latest();
    let seed_price = version.fee_version.random_draw.seed_price;
    let mut owed = Vec::new();
    for is_drawn in [false, true] {
        let customize = |contract: &mut DataContract| add_a_rarity(contract, is_drawn);
        let game = Sponsorship::build_customized(
            version,
            ContractOwner,
            false,
            RICH,
            RICH,
            15,
            None,
            customize,
        );
        let mut game = game;
        let user = player(&mut game, 100, RICH);
        let cards = cards(&game, &user, 0, 2, ContractOwner).await;
        let items = cards.iter().flat_map(|card| {
            let StateTransition::Batch(batch) = tests::decoded(card) else {
                panic!("a card is a batch");
            };
            let items = batch
                .transitions_iter()
                .map(|item| item.to_owned_transition());
            items.collect::<Vec<_>>()
        });
        let mut both = StateTransition::from(BatchTransition::V1(BatchTransitionV1 {
            owner_id: user.identity.id(),
            transitions: items.collect(),
            ..Default::default()
        }));
        let level: Option<fn(_, _) -> _> = Some(|_, _| Ok(SecurityLevel::HIGH));
        both.sign_external(&user.critical_key, &user.signer, level)
            .await
            .unwrap();
        let both = both.serialize_to_bytes().unwrap();
        owed.push([&cards[0], &both].map(|one| tests::owed(&game.platform, one)));
    }
    let [without, with] = &owed[..] else {
        panic!("two games");
    };
    for (count, (without, with)) in (1..).zip(without.iter().zip(with)) {
        assert_eq!(
            (without.len(), with.len()),
            (2, 2),
            "the signer and the sponsor"
        );
        let price = count * seed_price;
        let is_price = |more| (price..price + seed_price / 10).contains(&more);
        let (without, with) = (without[1], with[1]);
        assert!(is_price(with.0 - without.0), "{without:?} {with:?}");
        assert!(is_price(with.1 - without.1), "{without:?} {with:?}");
    }
}

/// Gives the cards a rarity, which the next block draws or the user may name.
fn add_a_rarity(contract: &mut DataContract, is_drawn: bool) {
    let (id, config, tokens) = (
        contract.id(),
        contract.config().clone(),
        contract.tokens().clone(),
    );
    let card = contract.document_types_mut().get_mut("card").unwrap();
    let mut schema = card.schema().clone();
    let position = schema["properties"].as_map().unwrap().len() as u32;
    let mut rarity =
        platform_value!({ "type": "integer", "minimum": 1, "maximum": 100, "position": position });
    if is_drawn {
        let function = platform_value!({ "function": "sys.random.uniform", "params": [] });
        rarity
            .insert("generatedFrom".to_string(), function)
            .unwrap();
    }
    schema["properties"]
        .insert("rarity".to_string(), rarity)
        .unwrap();
    let parsed = DocumentType::try_from_schema(
        id,
        1,
        config.version(),
        "card",
        schema,
        None,
        &tokens,
        &config,
        true,
        &mut vec![],
        PlatformVersion::latest(),
    );
    *card = parsed.unwrap();
    assert_eq!(card.random_draw_work() > 0, is_drawn);
}
