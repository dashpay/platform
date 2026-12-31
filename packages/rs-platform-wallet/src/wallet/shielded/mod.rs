//! Feature-gated shielded (Orchard / Halo 2) wallet support.

pub mod wallet_drain;
pub use wallet_drain::{WalletDrainPreview, WalletDrainPreviewStatus};
pub mod activity;
pub mod activity_recorder;
pub mod anchor_cache;
pub mod balance;
pub(crate) mod balance_emitter;
#[cfg(test)]
mod balance_emitter_tests;
#[cfg(test)]
mod balance_tests;
#[cfg(test)]
mod cancelled_scan_tests;
pub(crate) mod contact_address;
#[cfg(test)]
mod contact_address_tests;
pub mod coordinator;
pub mod dispatch;
pub mod file_store;
#[cfg(test)]
mod first_seen_activity_tests;
#[cfg(test)]
mod fresh_address_scan_tests;
pub mod fund_from_asset_lock;
pub mod keys;
#[cfg(test)]
mod keyset_spend_tests;
pub mod note_selection;
pub mod operations;
mod pending_batches;
pub mod proposals;
pub mod prover;
mod rebroadcast_pace;
pub mod received_payments;
#[cfg(test)]
mod received_payments_tests;
#[cfg(test)]
mod refused_pass_tests;
#[cfg(test)]
mod restarted_scan_tests;
pub mod seed_pool;
pub mod store;
pub mod sync;
pub mod tip_payment;
#[cfg(test)]
mod tip_payment_tests;
mod tip_recipients;
pub mod tips;
pub mod token_pool;
pub(crate) mod token_pool_identity;
pub(crate) mod token_pool_identity_spend;
#[cfg(test)]
mod token_pool_pass_tests;
pub mod transfer_hold;
mod tree_check;
#[cfg(test)]
mod tree_check_tests;
mod untold_rotations;
// Which contact codes this device showed.
mod shown_contact_codes;
pub mod wallet_drain_recovery;
pub use tip_payment::{
    parse_shielded_tip_amount, ShieldedIdentityBalance, ShieldedTipAdmission, ShieldedTipRecipient,
    ShieldedTipRecipientChange, ShieldedTipReview, ShieldedTipSource,
    SHIELDED_IDENTITY_BALANCE_WAIT,
};
pub use tips::{
    is_shielded_identity_account, shielded_identity_account_index, SHIELDED_IDENTITY_ACCOUNT_BASE,
};
#[cfg(test)]
mod spend_admission_tests;
#[cfg(test)]
pub(crate) mod viewing_key_bind_tests;
#[cfg(test)]
mod wallet_drain_tests;

pub use activity::{
    compute_activity_id, derive_activity_from_scan_data, shielded_memo_text,
    sort_activity_for_display, ScanDeriveInput, ShieldedActivityEntry, ShieldedActivityKind,
    ShieldedActivityStatus, ShieldedDirection,
};
pub use anchor_cache::{RecordedAnchorCache, RECORDED_ANCHOR_CACHE_TTL};
pub use balance::{
    ShieldedBalanceSource, ShieldedBalanceUpdate, ShieldedLocalAccountBalance,
    ShieldedLocalBalanceSnapshot, ShieldedLocalBalanceState, ShieldedOrdinaryBalance,
};
pub(crate) use contact_address::ContactShieldedAddresses;
pub use coordinator::NetworkShieldedCoordinator;
pub use dispatch::{
    DispatchRefused, DispatchedNote, DispatchedTokenSpend, ShieldedDispatch, ShieldedDispatchKind,
    ShieldedDispatchPayload,
};
pub use file_store::{FileBackedShieldedStore, FileShieldedStoreError};
pub use keys::{AccountViewingKeys, OrchardKeySet};
pub use note_selection::TokenPoolSpendKind;
pub use operations::{
    ShieldedTokenPurchaseAvailability, ShieldedTokenPurchaseOutcome, ShieldedTokenSpendOutcome,
    ShieldedTokenSpendPreview,
};
pub use proposals::{SentShieldedTransfer, ShieldedProposalRefusal, ShieldedTransferProposal};
pub use prover::CachedOrchardProver;
pub use received_payments::{
    PaidShieldedAddress, ReceivedShieldedPayment, ReceivedShieldedPayments,
};
pub use seed_pool::{SeedPoolOutcome, SeedPoolProgress, DEFAULT_SEED_POOL_TARGET_NOTES};
pub use store::{
    ContactRequestPair, IdentityDebitRecoveryRecord, IdentityDebitRecoveryStatus,
    InMemoryShieldedStore, PaidContactRequest, PrivateContactPayment, PrivatePaymentEntry,
    PrivatePaymentRecord, ShieldedNote, ShieldedOutgoingNote, ShieldedStore, SubwalletId,
};
pub use sync::{ShieldedSyncSummary, SyncNotesResult};
pub use token_pool::{ShieldedTokenPoolBalance, ShieldedTokenPoolWatch};
pub use transfer_hold::{ShieldedTransferHold, UnresolvedShieldedTransfer};

pub(super) const CAUGHT_UP_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(30);
