//! Token state-transition operations on `IdentityWallet`.
//!
//! Each action — transfer, mint, burn, freeze, unfreeze, claim,
//! destroy_frozen_funds, pause, resume, set_price, purchase, update_config —
//! is an identity-as-actor operation, so it lives here next to the rest of
//! the identity-lifecycle and DashPay surface (same precedent as the
//! DashPay merge described in the parent `mod.rs`). Token *bookkeeping*
//! (watch / sync / balance) lives on
//! [`IdentitySyncManager`](crate::manager::identity_sync::IdentitySyncManager)
//! because it's wallet-scoped, not identity-scoped.

mod claim;
mod group_actions;
mod helpers;
mod mint;
mod purchase;
mod set_price;
mod transfer;
mod update_config;

pub use update_config::TokenConfigUpdateOutcome;
