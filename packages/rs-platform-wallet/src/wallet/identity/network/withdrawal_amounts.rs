//! What a credit withdrawal of an identity may be.

use crate::changeset::PlatformWalletPersistence;
use crate::manager::PlatformWalletManager;
use crate::WalletResult;

use dash_sdk::platform::transition::DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::fee::Credits;
use dpp::version::PlatformVersion;
use dpp::withdrawal::{max_withdrawal_amount_with_core_fee, min_withdrawal_amount_with_core_fee};

/// The amounts a credit withdrawal of an identity may have. They are for the Core fee rate that the
/// wallet's identity withdrawals and masternode claims pay
/// ([`DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE`]), and for a withdrawal without a `user_fee_increase`:
/// one with it can cost more than [`Self::fee_reserve`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdentityWithdrawalAmounts {
    /// The smallest withdrawal Platform accepts, whatever the balance: its minimum payout and the
    /// Core fee, which is taken out of the amount. Before protocol version 14 the fee was not, and
    /// Platform accepts less than this.
    pub minimum: Credits,
    /// The largest withdrawal the balance allows, in whole duffs: Core pays nothing smaller.
    /// `None` while the balance does not cover [`Self::minimum`] and [`Self::fee_reserve`]. What
    /// depends on the rest of Platform is not in it, such as the credits it must hold in total for
    /// a very large withdrawal.
    pub maximum: Option<Credits>,
    /// What Platform requires the identity to hold beside the amount, for the withdrawal's own fee.
    pub fee_reserve: Credits,
}

impl IdentityWithdrawalAmounts {
    /// The amounts for an identity that holds `balance`.
    ///
    /// # Errors
    ///
    /// When `platform_version` selects a rule for the largest withdrawal that this build does not
    /// know.
    pub fn for_balance(balance: Credits, platform_version: &PlatformVersion) -> WalletResult<Self> {
        let core_fee_per_byte = DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE;
        let minimum = min_withdrawal_amount_with_core_fee(core_fee_per_byte, platform_version);
        let fee_reserve = platform_version
            .fee_version
            .state_transition_min_fees
            .credit_withdrawal;
        let largest = max_withdrawal_amount_with_core_fee(core_fee_per_byte, platform_version)
            .map_err(dash_sdk::Error::from)?
            .min(balance.saturating_sub(fee_reserve));
        let largest = largest - largest % CREDITS_PER_DUFF;
        Ok(Self {
            minimum,
            maximum: (largest >= minimum).then_some(largest),
            fee_reserve,
        })
    }
}

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    /// What a withdrawal from an identity holding `balance` credits may be, by the rules of the
    /// protocol version the SDK runs at. Local; the balance is the caller's, read beforehand. The
    /// identity need not be one of a wallet: a masternode's owner identity pays the same.
    ///
    /// [`PlatformWallet::withdraw_identity_credits`](crate::PlatformWallet::withdraw_identity_credits)
    /// refuses an amount outside the protocol's own limits before it signs. It does not check
    /// that the balance covers the amount and the fee reserve, which this range adds. An amount
    /// inside the protocol limits that the balance cannot cover is signed and sent, and refused
    /// by the node. The other withdrawal calls check neither.
    pub fn identity_withdrawal_amounts(
        &self,
        balance: Credits,
    ) -> WalletResult<IdentityWithdrawalAmounts> {
        IdentityWithdrawalAmounts::for_balance(balance, self.sdk().version())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::dash_to_credits;

    /// The smallest payout, 1,000,000 credits, and the Core fee of a 190-byte asset unlock at 144
    /// duffs per byte.
    const MINIMUM: Credits = 28_360_000;
    const FEE_RESERVE: Credits = 340_000_000;

    fn amounts(balance: Credits) -> IdentityWithdrawalAmounts {
        IdentityWithdrawalAmounts::for_balance(balance, PlatformVersion::latest()).unwrap()
    }

    #[test]
    fn should_offer_no_withdrawal_until_the_balance_covers_the_minimum_and_the_fee() {
        for (balance, maximum) in [
            (0, None),
            (FEE_RESERVE, None),
            (FEE_RESERVE + MINIMUM - 1, None),
            (FEE_RESERVE + MINIMUM, Some(MINIMUM)),
        ] {
            let expected = IdentityWithdrawalAmounts {
                minimum: MINIMUM,
                maximum,
                fee_reserve: FEE_RESERVE,
            };
            assert_eq!(amounts(balance), expected, "{balance}");
        }
    }

    #[test]
    fn should_reserve_what_the_protocol_version_requires() {
        let version_15 = PlatformVersion::get(15).unwrap();
        let before = IdentityWithdrawalAmounts::for_balance(0, version_15).unwrap();

        assert_eq!(before.fee_reserve, 400_000_000);
        assert_eq!(amounts(0).fee_reserve, FEE_RESERVE);
    }

    /// Core pays whole duffs, so the rest of a duff would be lost.
    #[test]
    fn should_round_the_largest_withdrawal_down_to_whole_duffs() {
        let maximum = amounts(FEE_RESERVE + 100_000_999).maximum;

        assert_eq!(maximum, Some(100_000_000));
    }

    #[test]
    fn should_not_exceed_the_largest_withdrawal_of_the_protocol_version() {
        let latest = PlatformVersion::latest();
        let largest =
            max_withdrawal_amount_with_core_fee(DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE, latest)
                .unwrap();

        assert_eq!(amounts(dash_to_credits!(9000)).maximum, Some(largest));
    }
}
