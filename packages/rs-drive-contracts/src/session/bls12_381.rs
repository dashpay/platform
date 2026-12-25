//! Curve operations for contracts that check signatures and proofs.

use super::{Interrupt, Session};
use dashvm::abi::host::{Bls12381Operation, HostResponse};
use dpp::fee::Credits;
use dpp::smart_contract::refusal::ContractRequestRefusal as Refusal;
use dpp::util::bls12_381::{compute, MAX_DOMAIN_BYTES};

/// What SHA-256 takes in at a time.
const HASH_BLOCK_BYTES: usize = 64;

impl Session<'_, '_> {
    /// Computes on the curve. What it costs depends on the lengths alone, and is charged before
    /// anything is computed.
    pub(super) fn bls12_381(
        &mut self,
        operation: Bls12381Operation,
    ) -> Result<HostResponse, Interrupt> {
        let fees = &self.env.platform_version.fee_version;
        let prices = fees.smart_contract.bls12_381;
        let times = |price: Credits, count: usize| price.saturating_mul(count as Credits);
        let fee = match &operation {
            Bls12381Operation::SumG1 { points } => times(prices.g1_point, points.len()),
            Bls12381Operation::HashToG2 { message, domain } => {
                if domain.len() > MAX_DOMAIN_BYTES {
                    return Err(Refusal::TooLong.into());
                }
                let blocks = message.len() / HASH_BLOCK_BYTES + 1;
                prices
                    .hash_to_g2
                    .saturating_add(times(fees.hashing.sha256_per_block, blocks))
            }
            Bls12381Operation::CheckPairing { pairs } => {
                let pair = prices.g1_point + prices.g2_point + prices.pairing;
                prices
                    .pairing_product
                    .saturating_add(times(pair, pairs.len()))
            }
        };
        self.meter.charge_ahead(fee)?;
        compute(operation).map_err(|_| Refusal::InvalidPoint.into())
    }
}
