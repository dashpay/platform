//! DIP-17 platform payment address wallet and provider.

use std::collections::{BTreeMap, BTreeSet};

use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
pub use dpp::prelude::AddressNonce;

#[cfg(doc)]
use crate::PlatformWalletError;

pub mod admission_reserve;
mod archive_reserve;
mod balance_history;
#[cfg(test)]
mod cursor_tests;
mod fund_from_asset_lock;
pub use fund_from_asset_lock::address_funding_fee_reserve;
pub(crate) use fund_from_asset_lock::{
    funds_address_type, minimum_address_funding_asset_lock_duffs,
};
#[cfg(test)]
mod lock_order_tests;
pub mod p2pqkh;
mod preflight;
pub(crate) mod provider;
#[cfg(test)]
mod registration_tests;
#[cfg(test)]
mod scan_model_tests;
mod spend;
#[cfg(feature = "shielded")]
pub(in crate::wallet) use spend::gates_of;
#[cfg(feature = "shielded")]
pub(crate) use spend::SHIELD_FROM_ADDRESSES;
pub(crate) use spend::{AddressSpend, SignedAddressSpend};
mod sync;
mod transfer;
mod wallet;
mod withdrawal;

pub(crate) fn saturating_sum_credits<I>(iter: I) -> Credits
where
    I: IntoIterator<Item = Credits>,
{
    iter.into_iter().fold(0u64, Credits::saturating_add)
}

pub(crate) fn checked_sum_credits<I>(iter: I) -> Result<Credits, crate::PlatformWalletError>
where
    I: IntoIterator<Item = Credits>,
{
    iter.into_iter()
        .try_fold(0u64, |acc, c| acc.checked_add(c))
        .ok_or(crate::PlatformWalletError::InputSumOverflow)
}

#[cfg(test)]
pub(crate) use archive_reserve::version_charging_archive_fee;
pub(crate) use archive_reserve::{archive_fee_of_size, ArchiveReserve};
pub use balance_history::{
    AddressBalanceChange, AddressBalanceChangeEntry, AddressBalanceHistory,
    CompactedAddressBalanceChange, CompactedAddressBalanceChangeEntry,
};
pub use p2pqkh::{
    P2pqkhAddressBook, P2pqkhAddressBranch, P2pqkhAddressEntry, P2pqkhAddressHash,
    P2pqkhAddressRecord, P2pqkhAddressSlot, P2pqkhBalance, P2pqkhDiscovery, P2pqkhDiscoveryEnd,
    P2pqkhDiscoveryStop, P2pqkhSeedResolver, P2pqkhSeedSigner, WithP2pqkhSigner,
    DEFAULT_P2PQKH_KEY_TYPE, P2PQKH_DISCOVERY_PASS_LIMIT, P2PQKH_GAP_LIMIT,
};
pub use provider::{
    PerAccountPlatformAddressState, PerWalletPlatformAddressState, PlatformAddressTag,
};
#[cfg(feature = "shielded")]
pub(crate) use transfer::refuse_fee_above_limit;
pub use transfer::{BegunTransfer, TransferPlan, TransferPreflight};
#[cfg(feature = "shielded")]
pub(crate) use wallet::merge_platform_payment_candidate_addresses;
pub(crate) use wallet::platform_payment_account_candidate_addresses;
pub use wallet::PlatformAddressWallet;
pub use withdrawal::{BegunWithdrawal, WithdrawalPlan};

/// Specifies how input addresses are selected for a transaction.
pub enum InputSelection {
    /// Explicit inputs with balances (nonces fetched automatically).
    Explicit(BTreeMap<PlatformAddress, Credits>),
    /// Explicit inputs with known nonces and balances.
    ExplicitWithNonces(BTreeMap<PlatformAddress, (AddressNonce, Credits)>),
    /// Automatically select inputs from the account.
    ///
    /// In a transfer the candidates are the account's `P2pkh` addresses and its `P2pqkh` addresses
    /// the signer can sign for. A selection whose signed transition would be larger than a state
    /// transition may be (about a dozen `P2pqkh` inputs) is replaced by one that fits when there is
    /// one, and refused otherwise, as one above the input cap is.
    ///
    /// To choose, it asks Platform for the balance of every candidate address by name, in a proved
    /// query: the unused ones too, of both kinds, whether or not they end up as inputs. The node
    /// asked learns that those addresses belong together. A caller that wants to name only the
    /// addresses it spends from uses [`Self::Explicit`].
    ///
    /// Candidates are ordered balance-descending, filtered to balances `≥ min_input_amount`, and
    /// addresses that also appear as outputs are excluded (DPP rejects same-address input+output).
    /// Supported fee strategies: `[DeductFromInput(0)]` (fee comes out of the lex-smallest input's
    /// remaining balance) and `[ReduceOutput(0)]` (fee absorbed at chain time from the lex-smallest
    /// output); other shapes must use [`Self::Explicit`].
    ///
    /// # Errors
    ///
    /// Typed variants surface diagnosable failure shapes:
    /// [`PlatformWalletError::OnlyOutputAddressesFunded`] when every funded address is also a
    /// destination, [`PlatformWalletError::OnlyDustInputs`] when every funded balance is below
    /// `min_input_amount`, and the generic [`PlatformWalletError::AddressOperation`] otherwise.
    Auto,
    /// Withdraw exactly this many credits, with the wallet choosing the input addresses. Withdrawal
    /// only: a transfer's amount is the sum of its outputs, so [`PlatformAddressWallet::transfer`]
    /// refuses this variant with [`PlatformWalletError::InvalidParameter`].
    ///
    /// The amount is what leaves Platform (the sum of the inputs), the same figure
    /// [`WithdrawalPlan::net_withdrawable`] reports. Addresses below `min_input_amount` are
    /// skipped, the rest are taken largest first until they cover the amount plus the transition
    /// fee, and the fee is paid from what stays on the largest address.
    ///
    /// # Errors
    ///
    /// [`PlatformWalletError::WithdrawalAmountOutOfRange`] when the amount is
    /// below the protocol minimum or above what the account can withdraw.
    AutoForAmount(Credits),
}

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
