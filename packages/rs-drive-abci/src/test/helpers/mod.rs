/// Chain lock quorum fixtures
#[cfg(test)]
pub mod chain_lock_quorums;
/// Contract group fixtures
#[cfg(test)]
pub mod contract_groups;
/// DPNS fixtures
pub mod dpns;
/// The proofs a node makes around a registered state transition's block
pub mod execution_proofs;
/// Test helpers
pub mod fast_forward_to_block;
pub mod fee_pools;
#[cfg(test)]
pub(crate) mod masternode_history;
/// A block of state transitions without a chain around it
pub mod run_block;
pub mod setup;
#[cfg(test)]
pub mod state_mutation_guard;
/// Withdrawal fixtures
pub mod withdrawals;
// TODO: Move tests to appropriate place

#[cfg(test)]
mod tests {
    use rust_decimal::Decimal;
    mod overflow {
        use std::str::FromStr;

        #[test]
        fn test_u64_fee_conversion() {
            let processing_fee = u64::MAX;

            let decimal = super::Decimal::from_str(processing_fee.to_string().as_str())
                .expect("should convert u64::MAX to Decimal");

            let converted_to_u64: u64 = decimal
                .try_into()
                .expect("should convert Decimal back to u64::MAX");

            assert_eq!(processing_fee, converted_to_u64);
        }
    }
}
