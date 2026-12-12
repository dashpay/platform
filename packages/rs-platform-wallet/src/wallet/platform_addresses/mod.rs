//! DIP-17 platform payment address wallet and provider.

use std::collections::{BTreeMap, BTreeSet};

use dash_sdk::platform::address_sync::AddressFunds;
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
pub use dpp::prelude::AddressNonce;

use crate::PlatformWalletError;

mod balance_history;
#[cfg(test)]
mod cursor_tests;
mod fund_from_asset_lock;
#[cfg(test)]
mod lock_order_tests;
pub mod p2pqkh;
pub(crate) mod provider;
#[cfg(test)]
mod registration_tests;
#[cfg(test)]
mod scan_model_tests;
mod selection;
mod sync;
#[cfg(test)]
pub(super) mod test_harness;
mod transfer;
mod wallet;
mod withdrawal;

/// Saturating sum over wallet-derived `Credits`. For caller-supplied maps, prefer
/// [`checked_sum_credits`] so overflows report [`PlatformWalletError::InputSumOverflow`].
pub(crate) fn saturating_sum_credits<I>(iter: I) -> Credits
where
    I: IntoIterator<Item = Credits>,
{
    iter.into_iter().fold(0u64, Credits::saturating_add)
}

/// Checked sum over caller-supplied `Credits`, returning [`PlatformWalletError::InputSumOverflow`].
pub(crate) fn checked_sum_credits<I>(iter: I) -> Result<Credits, PlatformWalletError>
where
    I: IntoIterator<Item = Credits>,
{
    iter.into_iter()
        .try_fold(0u64, |acc, c| acc.checked_add(c))
        .ok_or(PlatformWalletError::InputSumOverflow)
}

/// Outcome of comparing an incoming proof-attested `AddressFunds` against an existing entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FundsFreshness {
    /// Existing entry has a strictly later `(as_of_height, nonce)`.
    Stale,
    /// Incoming entry is identical to existing.
    Unchanged,
    /// Incoming entry is newer (or no existing entry).
    Fresher,
}

/// Compare `incoming` against `existing` by height-pin authority, breaking same-block ties by nonce.
pub(crate) fn compare_funds_freshness(
    existing: Option<AddressFunds>,
    incoming: AddressFunds,
) -> FundsFreshness {
    match existing {
        Some(held) if (incoming.as_of_height, incoming.nonce) < (held.as_of_height, held.nonce) => {
            FundsFreshness::Stale
        }
        Some(held) if held == incoming => FundsFreshness::Unchanged,
        _ => FundsFreshness::Fresher,
    }
}

/// Whether `incoming_height` is at least as fresh as `existing`'s height pin (used by scan passes
/// whose incremental catch-up does not update nonces).
pub(crate) fn is_height_at_least_as_fresh(
    existing: Option<&AddressFunds>,
    incoming_height: u64,
) -> bool {
    existing.is_none_or(|held| incoming_height >= held.as_of_height)
}

/// Whether `funds` carries zero balance and zero nonce (never funded or removed from state).
pub(crate) fn is_zero_funds(funds: AddressFunds) -> bool {
    funds.balance == 0 && funds.nonce == 0
}

pub use balance_history::{
    AddressBalanceChange, AddressBalanceChangeEntry, AddressBalanceHistory,
    CompactedAddressBalanceChange, CompactedAddressBalanceChangeEntry,
};
pub use p2pqkh::{
    P2pqkhAddressBook, P2pqkhAddressBranch, P2pqkhAddressEntry, P2pqkhAddressHash,
    P2pqkhAddressRecord, P2pqkhAddressSlot, P2pqkhBalance, P2pqkhSeedSigner, WithP2pqkhSigner,
    DEFAULT_P2PQKH_KEY_TYPE, P2PQKH_GAP_LIMIT,
};
pub use provider::{
    PerAccountPlatformAddressState, PerWalletPlatformAddressState, PlatformAddressTag,
};
#[cfg(feature = "shielded")]
pub(crate) use wallet::merge_platform_payment_candidate_addresses;
pub(crate) use wallet::platform_payment_account_candidate_addresses;
pub use wallet::PlatformAddressWallet;
pub use withdrawal::WithdrawalPlan;

/// Specifies how input addresses are selected for a transaction.
///
/// The wallet's `P2pqkh` addresses are spent with a [`P2pqkhSeedSigner`]
/// ([`PlatformAddressWallet::p2pqkh_signer`]), alone or inside [`WithP2pqkhSigner`].
/// Both automatic variants include the account's `P2pqkh` addresses that the signer can sign for
/// alongside its `P2pkh` addresses.
pub enum InputSelection {
    /// Explicit inputs with balances (nonces fetched automatically).
    Explicit(BTreeMap<PlatformAddress, Credits>),
    /// Explicit inputs with known nonces and balances.
    ExplicitWithNonces(BTreeMap<PlatformAddress, (AddressNonce, Credits)>),
    /// Automatically select inputs from the account, querying Platform for every candidate's
    /// proved balance.
    ///
    /// Candidates are filtered to balances `>= min_input_amount`, excluding output addresses,
    /// and ordered balance-descending. For transfers, only `[DeductFromInput(0)]` and
    /// `[ReduceOutput(0)]` are supported; oversized post-quantum selections fall back to a
    /// smaller-witness selection that fits.
    Auto,
    /// Withdraw exactly this many credits, with the wallet choosing input addresses.
    /// Withdrawal only (`transfer` rejects with [`PlatformWalletError::InvalidParameter`]).
    /// Returns [`PlatformWalletError::WithdrawalAmountOutOfRange`] when out of bounds.
    AutoForAmount(Credits),
}

/// Partition `addresses` into batches of at most `limit` (at least 1). Empty input yields no batch.
pub(crate) fn address_lookup_batches(
    addresses: BTreeSet<PlatformAddress>,
    limit: usize,
) -> Vec<BTreeSet<PlatformAddress>> {
    addresses
        .into_iter()
        .collect::<Vec<_>>()
        .chunks(limit.max(1))
        .map(|batch| batch.iter().copied().collect())
        .collect()
}
