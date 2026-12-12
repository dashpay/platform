//! Asset lock tracking.
//!
//! Tracks asset lock transactions from build through finality (IS/CL) and
//! terminal consumption tombstones. Private keys are never stored — they are
//! re-derived from `funding_type` + `identity_index`.

use dashcore::{OutPoint, Transaction};
use dpp::prelude::AssetLockProof;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use crate::changeset::{AssetLockEntry, ShieldedRecipientRaw};

/// Asset lock lifecycle status on Core/Platform.
///
/// NOT `#[non_exhaustive]` by design so cross-crate matches catch new variants.
/// Schema-coupled to SQLite `lifecycle_blob`: never reorder existing variants;
/// keep `sqlite::schema::asset_locks::status_str` and `ASSET_LOCK_STATUS_LABELS`
/// in sync.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum AssetLockStatus {
    Built,
    /// A broadcast attempt was not definitely rejected before dispatch.
    Broadcast,
    InstantSendLocked,
    ChainLocked,
    /// Successfully consumed on Platform (terminal; retained for history).
    Consumed,
    /// Core finality is authenticated (with ChainLock proof), but Platform-side
    /// consumption is unknown (reconstructed from chain or unauthenticated
    /// already-consumed reconciliation).
    RecoveredFromChain,
    /// Durable wallet-drain completion receipt (terminal; written only by
    /// `complete_wallet_drain`).
    DrainCompleted,
}

impl AssetLockStatus {
    /// Terminal for generic lifecycle and coin-selection purposes.
    pub fn is_consumed(&self) -> bool {
        matches!(self, Self::Consumed | Self::DrainCompleted)
    }

    /// Whether a resume can still take the lock on (no evidence of Platform spend).
    pub fn is_resumable(&self) -> bool {
        matches!(
            self,
            Self::Built | Self::Broadcast | Self::InstantSendLocked | Self::ChainLocked
        )
    }
}

/// A tracked asset lock (private keys are never stored here).
#[derive(Debug, Clone)]
pub struct TrackedAssetLock {
    /// Stable host operation identifier, retained through consumption and restart.
    pub operation_id: Option<[u8; 16]>,
    /// Credit output outpoint (txid + vout).
    pub out_point: OutPoint,
    pub transaction: Transaction,
    /// Standard (BIP44/BIP32) family index handed to the build. Funding may
    /// still come from pooled accounts, so lookups search every funding family.
    pub account_index: u32,
    pub funding_type: AssetLockFundingType,
    pub identity_index: u32,
    pub amount: u64,
    pub status: AssetLockStatus,
    /// Proof available once IS-locked, ChainLocked, or RecoveredFromChain.
    pub proof: Option<AssetLockProof>,
    /// Immutable Orchard recipient recorded before dispatch for shielded funding.
    pub shielded_recipient: Option<ShieldedRecipientRaw>,
}

impl From<&TrackedAssetLock> for AssetLockEntry {
    fn from(lock: &TrackedAssetLock) -> Self {
        Self {
            operation_id: lock.operation_id,
            out_point: lock.out_point,
            transaction: lock.transaction.clone(),
            account_index: lock.account_index,
            funding_type: lock.funding_type,
            identity_index: lock.identity_index,
            amount_duffs: lock.amount,
            status: lock.status.clone(),
            proof: lock.proof.clone(),
            shielded_recipient: lock.shielded_recipient,
        }
    }
}
