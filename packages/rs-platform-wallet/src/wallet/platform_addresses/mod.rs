//! DIP-17 platform payment address wallet and provider.

use std::collections::{BTreeMap, BTreeSet};

use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
pub use dpp::prelude::AddressNonce;

#[cfg(doc)]
use crate::PlatformWalletError;

mod balance_history;
mod fund_from_asset_lock;
pub mod p2pqkh;
pub(crate) mod provider;
mod sync;
mod transfer;
mod wallet;
mod withdrawal;

/// Saturating sum over `Credits` (== `u64`) — total credit supply is far
/// below `u64::MAX`, so saturation is unreachable in practice but the policy
/// keeps debug-build panics off the table. Use this only for sums over
/// wallet-derived balances; for caller-supplied input maps prefer
/// [`checked_sum_credits`] so a bogus FFI input is reported as
/// [`crate::PlatformWalletError::InputSumOverflow`] rather than silently
/// saturating to `u64::MAX`.
pub(crate) fn saturating_sum_credits<I>(iter: I) -> Credits
where
    I: IntoIterator<Item = Credits>,
{
    iter.into_iter().fold(0u64, Credits::saturating_add)
}

/// Checked sum over `Credits` for caller-supplied input maps. Returns
/// [`crate::PlatformWalletError::InputSumOverflow`] on overflow so a
/// bogus FFI caller cannot trigger a silent saturation downstream.
pub(crate) fn checked_sum_credits<I>(iter: I) -> Result<Credits, crate::PlatformWalletError>
where
    I: IntoIterator<Item = Credits>,
{
    iter.into_iter()
        .try_fold(0u64, |acc, c| acc.checked_add(c))
        .ok_or(crate::PlatformWalletError::InputSumOverflow)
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
/// The automatic variants choose among the account's `P2pkh` addresses. To
/// spend from the wallet's `P2pqkh` addresses, name them as explicit inputs
/// and sign with a
/// [`P2pqkhSeedSigner`] ([`PlatformAddressWallet::p2pqkh_signer`]), by itself
/// or in front of the signer of the other inputs ([`WithP2pqkhSigner`]).
pub enum InputSelection {
    /// Explicit inputs with balances (nonces fetched automatically).
    Explicit(BTreeMap<PlatformAddress, Credits>),
    /// Explicit inputs with known nonces and balances.
    ExplicitWithNonces(BTreeMap<PlatformAddress, (AddressNonce, Credits)>),
    /// Automatically select inputs from the account.
    ///
    /// Candidates are ordered balance-descending, filtered to balances
    /// `≥ min_input_amount`, and addresses that also appear as outputs
    /// are excluded (DPP rejects same-address input+output). Supported
    /// fee strategies: `[DeductFromInput(0)]` (fee comes out of the
    /// lex-smallest input's remaining balance) and `[ReduceOutput(0)]`
    /// (fee absorbed at chain time from the lex-smallest output);
    /// other shapes must use [`Self::Explicit`].
    ///
    /// # Errors
    ///
    /// Typed variants surface diagnosable failure shapes:
    /// [`PlatformWalletError::OnlyOutputAddressesFunded`] when every
    /// funded address is also a destination,
    /// [`PlatformWalletError::OnlyDustInputs`] when every funded balance
    /// is below `min_input_amount`, and the generic
    /// [`PlatformWalletError::AddressOperation`] otherwise.
    Auto,
    /// Withdraw exactly this many credits, with the wallet choosing the
    /// input addresses. Withdrawal only: a transfer's amount is the sum of
    /// its outputs, so [`PlatformAddressWallet::transfer`] refuses this
    /// variant with [`PlatformWalletError::InvalidParameter`].
    ///
    /// The amount is what leaves Platform (the sum of the inputs), the same
    /// figure [`WithdrawalPlan::net_withdrawable`] reports. Addresses below
    /// `min_input_amount` are skipped, the rest are taken largest first until
    /// they cover the amount plus the transition fee, and the fee is paid
    /// from what stays on the largest address.
    ///
    /// # Errors
    ///
    /// [`PlatformWalletError::WithdrawalAmountOutOfRange`] when the amount is
    /// below the protocol minimum or above what the account can withdraw.
    AutoForAmount(Credits),
}

/// `addresses` in batches of at most `limit`, the number of addresses a node answers for in
/// one query. Every address is in exactly one batch; no address makes no batch.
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
