use key_wallet::wallet::managed_wallet_info::fee::FeeRate;
use key_wallet::wallet::managed_wallet_info::transaction_builder::TransactionBuilder;

/// Fee rate, in duffs per kB, of every Core transaction the wallet builds.
///
/// Masternodes InstantSend-lock a transaction only when its fee rate is high enough for
/// the current mempool depth, so the old 1 duff/byte relay minimum is not enough.
pub const CORE_FEE_RATE_DUFFS_PER_KB: u64 = 100_000;

/// Returns [`CORE_FEE_RATE_DUFFS_PER_KB`] as a [`FeeRate`].
pub fn core_fee_rate() -> FeeRate {
    FeeRate::new(CORE_FEE_RATE_DUFFS_PER_KB)
}

/// Returns the fee of a `size_bytes`-byte transaction at [`core_fee_rate`],
/// rounded up as key-wallet's builder rounds it, or `None` if it overflows.
pub fn core_fee_for_size(size_bytes: u64) -> Option<u64> {
    let product = u128::from(CORE_FEE_RATE_DUFFS_PER_KB) * u128::from(size_bytes);
    u64::try_from(product.div_ceil(1000)).ok()
}

/// Returns an empty builder priced at [`core_fee_rate`] that spends only final
/// coins.
///
/// Every Core transaction the wallet builds starts here, so none falls back to
/// key-wallet's own default rate, and none selects a coin that is neither
/// confirmed nor InstantSend-locked. That includes the wallet's own change in
/// the mempool: when the send that made it never reached the network, a
/// payment built on it is one no node accepts, and each further send extends
/// the chain.
pub fn core_transaction_builder() -> TransactionBuilder {
    #[expect(
        clippy::disallowed_methods,
        reason = "the one place a builder is created; it sets the wallet's fee rate"
    )]
    let builder = TransactionBuilder::new();
    builder.set_fee_rate(core_fee_rate()).require_final_inputs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_price_a_size_as_the_builder_does() {
        for size in [0, 1, 226, 1_558, 37_078] {
            assert_eq!(
                core_fee_for_size(size as u64),
                Some(core_fee_rate().calculate_fee(size))
            );
        }
        // The product overflows u64 here, the fee does not.
        assert_eq!(
            core_fee_for_size(1_000_000_000_000_000),
            Some(100_000_000_000_000_000)
        );
        assert_eq!(core_fee_for_size(u64::MAX), None);
    }

    #[test]
    fn should_charge_100_duffs_per_byte() {
        let fee = core_fee_rate().calculate_fee(226);
        assert_eq!(fee, 22_600);
        assert_eq!(core_fee_rate().as_sat_per_kb(), CORE_FEE_RATE_DUFFS_PER_KB);
    }
}
