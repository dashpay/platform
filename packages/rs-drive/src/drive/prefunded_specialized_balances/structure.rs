use crate::drive::contract::paths::{
    PREFUNDED_BALANCES_FOR_CONTRACT_MODERATOR_FEES, PREFUNDED_BALANCES_FOR_CONTRACT_OWNER_FEES,
};
use crate::drive::prefunded_specialized_balances::{
    PREFUNDED_BALANCES_FOR_TOKEN_ORDERS, PREFUNDED_BALANCES_FOR_VOTING,
};
use crate::drive::RootTree;
use crate::structure::{ElementKind, StructureNode};
use platform_version::version::feature_initial_protocol_versions::TOKEN_MARKETPLACE_INITIAL_PROTOCOL_VERSION;

/// Balances set aside to pay for specific later state transitions
pub(crate) fn structure() -> StructureNode {
    StructureNode::fixed(
        "prefunded_balances",
        &[RootTree::PreFundedSpecializedBalances as u8],
        "PreFundedSpecializedBalances",
        "RootTree::PreFundedSpecializedBalances",
    )
    .kind(ElementKind::SumTree)
    .source("packages/rs-drive/src/drive/mod.rs")
    .describe(
        "Credits put aside in advance to fund specific \
         state transitions, such as masternode votes on a \
         contested resource.",
    )
    .child(
        StructureNode::fixed(
            "for_voting",
            &[PREFUNDED_BALANCES_FOR_VOTING],
            "ForVoting",
            "PREFUNDED_BALANCES_FOR_VOTING",
        )
        .kind(ElementKind::SumTree)
        .source("packages/rs-drive/src/drive/prefunded_specialized_balances/mod.rs")
        .describe(
            "Balances that pay for votes on contested \
             resources.",
        )
        .child(
            StructureNode::identifier(
                "balance",
                "specialized_balance_id",
                "The id of the vote poll the balance pays for",
            )
            .kind(ElementKind::SumItem)
            .value("credits")
            .describe("What is left to pay for votes on this poll."),
        ),
    )
    .child(contract_fee_pots(
        "owner_fee_pots",
        PREFUNDED_BALANCES_FOR_CONTRACT_OWNER_FEES,
        "ContractOwnerFees",
        "PREFUNDED_BALANCES_FOR_CONTRACT_OWNER_FEES",
        "The owner parts of every contract's document action fees, \
         until the contract owner claims them, or, on a contract that declares fee \
         shares, the holders of its shares.",
        "What the contract's owner can claim, at most once per epoch. On a contract \
         that declares fee shares, what the holders of its shares claim their holdings \
         from, each for itself.",
    ))
    .child(
        StructureNode::fixed(
            "for_token_orders",
            &[PREFUNDED_BALANCES_FOR_TOKEN_ORDERS],
            "ForTokenOrders",
            "PREFUNDED_BALANCES_FOR_TOKEN_ORDERS",
        )
        .kind(ElementKind::SumTree)
        .since(TOKEN_MARKETPLACE_INITIAL_PROTOCOL_VERSION)
        .source("packages/rs-drive/src/drive/prefunded_specialized_balances/mod.rs")
        .book("data-model/token-marketplace.md")
        .describe(
            "The credits the token marketplace holds in escrow \
             for open offers.",
        )
        .child(
            StructureNode::identifier("offer", "order_id", "The offer's order id")
                .kind(ElementKind::SumItem)
                .lazy()
                .value("credits")
                .describe("What one open offer still holds."),
        ),
    )
    .child(contract_fee_pots(
        "moderators_fee_pots",
        PREFUNDED_BALANCES_FOR_CONTRACT_MODERATOR_FEES,
        "ContractModeratorFees",
        "PREFUNDED_BALANCES_FOR_CONTRACT_MODERATOR_FEES",
        "The moderators parts of every contract's document action \
         fees, until a member of the moderation team claims them \
         for the team.",
        "What the contract's moderation team shares equally, at \
         most once per epoch.",
    ))
}

/// One of the two sum trees of contract fee pots: they differ in key and wording only.
fn contract_fee_pots(
    id: &'static str,
    key: u8,
    name: &'static str,
    constant: &'static str,
    description: &'static str,
    pot_description: &'static str,
) -> StructureNode {
    StructureNode::fixed(id, &[key], name, constant)
        .kind(ElementKind::SumTree)
        .since(14)
        .source("packages/rs-drive/src/drive/contract/paths.rs")
        .book("fees/overview.md")
        .describe(description)
        .child(
            StructureNode::identifier("pot", "contract_id", "The data contract id")
                .kind(ElementKind::SumItem)
                .lazy()
                .value("credits")
                .describe(pot_description),
        )
}
