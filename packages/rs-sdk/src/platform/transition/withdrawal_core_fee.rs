//! The Core fee rate credit withdrawals pay by default.

/// The Core fee rate, in duffs per byte, a credit withdrawal pays when its
/// caller does not choose one. It applies to identity (including masternode
/// reward claims), Platform address and shielded withdrawals alike: each
/// becomes a Core asset unlock transaction paying this rate on its size.
/// From protocol version 14 that fee is taken out of the withdrawn amount;
/// before it, the payout keeps the whole amount.
///
/// Platform accepts only a non-zero Fibonacci rate, and from protocol version
/// 14 none above `max_core_fee_per_byte`, so this cannot simply follow the
/// wallet's 100 duffs/byte rate for its own Core transactions: 144 is the
/// smallest accepted rate at or above it.
pub const DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE: u32 = 144;

#[cfg(test)]
mod tests {
    use super::DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE;
    use dpp::util::is_non_zero_fibonacci_number::is_non_zero_fibonacci_number;
    use dpp::version::PlatformVersion;

    /// The value is pinned here; that it is the smallest accepted rate at or above the
    /// wallet's own Core fee rate is checked in rs-platform-wallet, which owns that rate.
    #[test]
    fn should_default_to_144_duffs_per_byte() {
        assert_eq!(DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE, 144);
    }

    #[test]
    fn should_default_to_a_core_fee_rate_platform_accepts() {
        assert!(is_non_zero_fibonacci_number(
            DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE as u64
        ));
        let max = PlatformVersion::latest()
            .system_limits
            .max_core_fee_per_byte
            .expect("the latest protocol version caps the Core fee rate");
        assert!(DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE <= max);
    }
}
