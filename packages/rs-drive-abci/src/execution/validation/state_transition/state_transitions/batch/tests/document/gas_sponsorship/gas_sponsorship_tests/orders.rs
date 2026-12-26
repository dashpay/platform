use super::*;
use crate::execution::engine::order_rules::{BlockOrder, EarlierOrders};
use dpp::dashcore::hashes::Hash;
use dpp::dashcore::{BlockHash, ChainLock};
use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy::ContractOwner;

/// How many of ten transitions, which the contract owner is to pay for, go into one order when the
/// user has this much.
async fn picked(user_credits: Credits, owner_credits: Credits) -> usize {
    let mut game = Sponsorship::new(ContractOwner, owner_credits, user_credits, 15);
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
    let creation = game.card_creation(ContractOwner).await;
    assert_matches!(
        game.process_and_commit(&creation),
        SuccessfulExecution { .. }
    );
    let mut offered = Vec::new();
    for nonce in 3..13 {
        let replacement = game.card_replacement_describing(2, nonce, 10, ContractOwner);
        offered.push(replacement.await.serialize_to_bytes().unwrap());
    }
    let order = BlockOrder {
        protocol_version: game.platform_version.protocol_version,
        core_height: 1,
        transactions: &offered,
        witnesses: &[],
    };
    let pick =
        game.platform
            .pick_for_order(&game.platform.core_rpc, order, EarlierOrders::default());
    pick.unwrap()
        .is_taken
        .iter()
        .filter(|taken| **taken)
        .count()
}

#[tokio::test]
async fn should_order_few_transitions_at_once_whose_signers_cannot_pay_for_a_refusal() {
    assert_eq!(picked(0, 100_000_000_000).await, 8);
    assert_eq!(picked(1_000_000_000, 100_000_000_000).await, 10);
}
