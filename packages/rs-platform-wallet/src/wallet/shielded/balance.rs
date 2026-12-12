//! Local, reservation-aware shielded balance snapshots (no network or seed access).

use std::collections::BTreeMap;

use crate::error::PlatformWalletError;
use crate::wallet::platform_wallet::WalletId;

use super::is_shielded_identity_account;

/// Evidence backing a local shielded ledger.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ShieldedBalanceSource {
    /// Keys are bound, but neither restored history nor a completed scan exists.
    #[default]
    NoHistory,
    /// Notes and/or a completed scan watermark were restored from persistence.
    Restored,
    /// A complete note scan succeeded in this process (including an empty pool).
    ScannedThisSession,
}

/// Balance and scan coverage for one bound Orchard account.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ShieldedLocalAccountBalance {
    /// Unspent credits excluding notes reserved by pending spends.
    pub spendable_credits: u64,
    /// Exclusive scan watermark (`Some(0)` preserves a completed empty-pool scan).
    pub last_scanned_index: Option<u64>,
    pub source: ShieldedBalanceSource,
}

impl ShieldedLocalAccountBalance {
    /// True when the ledger rests on restored history or a completed scan.
    pub fn is_established(&self) -> bool {
        self.source != ShieldedBalanceSource::NoHistory
    }
}

/// Every account bound to one wallet, captured under one store read lock.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ShieldedLocalBalanceSnapshot {
    pub accounts: BTreeMap<u32, ShieldedLocalAccountBalance>,
}

/// Spendable ordinary-account shielded balance with establishment evidence.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ShieldedOrdinaryBalance {
    pub spendable_credits: u64,
    /// True when every ordinary account is established (trivially true if none exist).
    pub established: bool,
}

impl ShieldedLocalBalanceSnapshot {
    /// Sum spendable credits across ordinary (non-identity) accounts; rejects `u64` overflow.
    pub fn ordinary_balance(&self) -> Result<ShieldedOrdinaryBalance, PlatformWalletError> {
        self.accounts
            .iter()
            .filter(|(account, _)| !is_shielded_identity_account(**account))
            .try_fold(
                ShieldedOrdinaryBalance {
                    spendable_credits: 0,
                    established: true,
                },
                |total, (_, balance)| {
                    let spendable_credits = total
                        .spendable_credits
                        .checked_add(balance.spendable_credits)
                        .ok_or_else(|| {
                            PlatformWalletError::ShieldedStoreError(
                                "wallet-wide shielded balance exceeds u64".to_string(),
                            )
                        })?;
                    Ok(ShieldedOrdinaryBalance {
                        spendable_credits,
                        established: total.established && balance.is_established(),
                    })
                },
            )
    }
}

/// Local shielded balance state; an unavailable ledger never masquerades as zero.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShieldedLocalBalanceState {
    Unbound,
    /// Keys registered, but ledger is not yet established or unreadable (e.g. `u64` overflow).
    RestoreIncomplete,
    Ready(ShieldedLocalBalanceSnapshot),
}

/// Latest local balance state pushed to the host when a wallet's state changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShieldedBalanceUpdate {
    pub wallet_id: WalletId,
    /// Strictly increasing per-wallet delivery revision starting at 1.
    pub revision: u64,
    pub state: ShieldedLocalBalanceState,
}
