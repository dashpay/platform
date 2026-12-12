//! Adapter turning upstream `WalletEvent`s into `PlatformWalletChangeSet`s.
//!
//! Upstream `key_wallet_manager::WalletManager` exposes a dedicated unbounded
//! `mpsc` persistence channel (`take_persistence_receiver()`) that delivers
//! every `WalletEvent` losslessly and in order. [`spawn_wallet_event_adapter`]
//! consumes that channel, folds buffered events per wallet, and forwards
//! changesets to [`PlatformWalletPersistence`](crate::changeset::PlatformWalletPersistence).
//!
//! Persistence deliberately lives outside `WalletManager` (putting per-wallet
//! locks inside the manager slowed SPV sync ~7x) and runs as a single consumer
//! because every event carries its `wallet_id`.

mod adapter;
mod cursor_barrier;
mod projection;
mod sent_payments;
#[cfg(test)]
mod tests;

pub use adapter::{spawn_wallet_event_adapter, spawn_wallet_event_adapter_with_durable_cursors};
pub use cursor_barrier::{
    DurableCursor, DurableCursorState, DurableCursors, RetiredBarrier, RewindBarrier,
};
pub(crate) use projection::spent_outpoints;
