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

/// Returns an empty builder priced at [`core_fee_rate`].
///
/// Every Core transaction the wallet builds starts here, so none falls back to
/// key-wallet's own default rate.
pub fn core_transaction_builder() -> TransactionBuilder {
    #[expect(
        clippy::disallowed_methods,
        reason = "the one place a builder is created; it sets the wallet's fee rate"
    )]
    let builder = TransactionBuilder::new();
    builder.set_fee_rate(core_fee_rate())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_charge_100_duffs_per_byte() {
        let fee = core_fee_rate().calculate_fee(226);
        assert_eq!(fee, 22_600);
        assert_eq!(core_fee_rate().as_sat_per_kb(), CORE_FEE_RATE_DUFFS_PER_KB);
    }
}
