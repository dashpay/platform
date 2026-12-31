//! The names the shielded writes report a refusal and a panic under, as their sources write
//! them.
//!
//! The source check in `guard` reads every source file as text, whatever features the crate is
//! built with, so this table is text too and is compiled without the `shielded` feature: the
//! check gives one answer with the feature and without it. The constants exist only with the
//! feature; `shielded` holds each to the name here.

/// One shielded export with the name it reports a refusal and a panic under: the constant its
/// source gives the panic guard, as written, and the name a host has seen.
pub(super) struct ShieldedOperation {
    pub(super) export: &'static str,
    pub(super) constant: &'static str,
    pub(super) seen_by_hosts: &'static str,
}

/// The shielded exports report a panic under the name of what they do, as they did when each
/// had a guard of its own, and not under their own name.
pub(super) const SHIELDED_OPERATIONS: &[ShieldedOperation] = &[
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_transfer",
        constant: "SHIELDED_TRANSFER_OPERATION",
        seen_by_hosts: "shielded transfer",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_transfer_with_plan",
        constant: "SHIELDED_TRANSFER_OPERATION",
        seen_by_hosts: "shielded transfer",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_unshield",
        constant: "SHIELDED_UNSHIELD_OPERATION",
        seen_by_hosts: "shielded unshield",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_unshield_with_plan",
        constant: "SHIELDED_UNSHIELD_OPERATION",
        seen_by_hosts: "shielded unshield",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_withdraw",
        constant: "SHIELDED_WITHDRAW_OPERATION",
        seen_by_hosts: "shielded withdraw",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_withdraw_with_plan",
        constant: "SHIELDED_WITHDRAW_OPERATION",
        seen_by_hosts: "shielded withdraw",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_identity_create_from_pool",
        constant: "IDENTITY_CREATE_FROM_POOL_OPERATION",
        seen_by_hosts: "shielded identity-create-from-pool",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_identity_create_from_pool_typed",
        constant: "IDENTITY_CREATE_FROM_POOL_OPERATION",
        seen_by_hosts: "shielded identity-create-from-pool",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_shield",
        constant: "SHIELD_OPERATION",
        seen_by_hosts: "shielded shield",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_shield_within_fee_limit",
        constant: "SHIELD_OPERATION",
        seen_by_hosts: "shielded shield",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_shield_with_mnemonic_resolver",
        constant: "SHIELD_OPERATION",
        seen_by_hosts: "shielded shield",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_shield_within_fee_limit_with_mnemonic_resolver",
        constant: "SHIELD_OPERATION",
        seen_by_hosts: "shielded shield",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_shield_from_identity",
        constant: "SHIELD_FROM_IDENTITY_OPERATION",
        seen_by_hosts: "shielded deposit from identity",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_shield_from_identity_to_recipient",
        constant: "SHIELD_FROM_IDENTITY_TO_RECIPIENT_OPERATION",
        seen_by_hosts: "shielded deposit from identity to recipient",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_identity_top_up_from_pool",
        constant: "IDENTITY_TOP_UP_FROM_POOL_OPERATION",
        seen_by_hosts: "shielded identity top up from pool",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_identity_top_up_from_pool_with_plan",
        constant: "IDENTITY_TOP_UP_FROM_POOL_OPERATION",
        seen_by_hosts: "shielded identity top up from pool",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_shield_to_recipient",
        constant: "SHIELD_TO_RECIPIENT_OPERATION",
        seen_by_hosts: "shielded shield to recipient",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit",
        constant: "SHIELD_TO_RECIPIENT_OPERATION",
        seen_by_hosts: "shielded shield to recipient",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_shield_to_recipient_with_mnemonic_resolver",
        constant: "SHIELD_TO_RECIPIENT_OPERATION",
        seen_by_hosts: "shielded shield to recipient",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit_with_mnemonic_resolver",
        constant: "SHIELD_TO_RECIPIENT_OPERATION",
        seen_by_hosts: "shielded shield to recipient",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_send_shielded_tip",
        constant: "SEND_TIP_OPERATION",
        seen_by_hosts: "shielded tip",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_send_shielded_tip_with_plan",
        constant: "SEND_TIP_OPERATION",
        seen_by_hosts: "shielded tip",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_token_purchase_from_pool",
        constant: "TOKEN_PURCHASE_OPERATION",
        seen_by_hosts: "shielded token purchase from pool",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_token_transfer",
        constant: "TOKEN_TRANSFER_OPERATION",
        seen_by_hosts: "shielded token transfer",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_token_unshield",
        constant: "TOKEN_UNSHIELD_OPERATION",
        seen_by_hosts: "shielded token unshield",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_token_shield_from_identity",
        constant: "TOKEN_SHIELD_OPERATION",
        seen_by_hosts: "shielded token shield from identity",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_token_purchase_to_pool_from_identity",
        constant: "TOKEN_PURCHASE_TO_POOL_OPERATION",
        seen_by_hosts: "shielded token purchase to pool from identity",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_token_mint_to_pool_from_identity",
        constant: "TOKEN_MINT_TO_POOL_OPERATION",
        seen_by_hosts: "shielded token mint to pool from identity",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_token_transfer_from_identity",
        constant: "TOKEN_TRANSFER_FROM_IDENTITY_OPERATION",
        seen_by_hosts: "shielded token transfer from identity",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_token_unshield_from_identity",
        constant: "TOKEN_UNSHIELD_FROM_IDENTITY_OPERATION",
        seen_by_hosts: "shielded token unshield from identity",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_token_burn_from_pool_from_identity",
        constant: "TOKEN_BURN_FROM_POOL_FROM_IDENTITY_OPERATION",
        seen_by_hosts: "shielded token burn from pool from identity",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_fund_from_asset_lock",
        constant: "FUND_FROM_ASSET_LOCK_OPERATION",
        seen_by_hosts: "shielded fund-from-asset-lock",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_fund_from_asset_lock_coinjoin_drain",
        constant: "COINJOIN_DRAIN_OPERATION",
        seen_by_hosts: "shielded CoinJoin-drain fund-from-asset-lock",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_resume_fund_from_asset_lock",
        constant: "RESUME_FUND_FROM_ASSET_LOCK_OPERATION",
        seen_by_hosts: "shielded resume fund-from-asset-lock",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_seed_pool_notes",
        constant: "SEED_POOL_OPERATION",
        seen_by_hosts: "shielded seed pool",
    },
    ShieldedOperation {
        export: "platform_wallet_manager_shielded_fund_from_wallet_drain_v2",
        constant: "WALLET_DRAIN_OPERATION",
        seen_by_hosts: "shielded wallet drain",
    },
];

/// The constant a shielded export gives the panic guard as its operation, as its source
/// writes it. `None` for an export that is not one of these.
pub(super) fn named_operation(plain: &str) -> Option<&'static str> {
    SHIELDED_OPERATIONS
        .iter()
        .find(|operation| operation.export == plain)
        .map(|operation| operation.constant)
}

/// The table is what the source check reads with and without the `shielded` feature: it names
/// every shielded pair once, and a constant holds one name whichever export reports under it.
#[test]
fn should_name_each_shielded_export_once_and_each_constant_alike() {
    assert_eq!(SHIELDED_OPERATIONS.len(), 36);
    for (position, operation) in SHIELDED_OPERATIONS.iter().enumerate() {
        for earlier in &SHIELDED_OPERATIONS[..position] {
            assert_ne!(
                earlier.export, operation.export,
                "{} is listed twice",
                operation.export
            );
            if earlier.constant == operation.constant {
                assert_eq!(
                    earlier.seen_by_hosts, operation.seen_by_hosts,
                    "{} is given two names",
                    operation.constant
                );
            }
        }
    }
}
