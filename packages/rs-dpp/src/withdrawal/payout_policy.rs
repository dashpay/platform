//! Registered masternode payout policies and the frozen outputs of an accepted withdrawal.

use crate::balances::credits::CREDITS_PER_DUFF;
use crate::fee::Credits;
use crate::identifier::Identifier;
use crate::util::is_non_zero_fibonacci_number::is_non_zero_fibonacci_number;
use dashcore::bls_sig_utils::BLSSignature;
use dashcore::consensus::Encodable;
use dashcore::hashes::{sha256d, HashEngine};
use dashcore::transaction::special_transaction::asset_unlock::qualified_asset_unlock::AssetUnlockPayload;
use dashcore::transaction::special_transaction::asset_unlock::request_info::AssetUnlockRequestInfo;
use dashcore::transaction::special_transaction::asset_unlock::unqualified_asset_unlock::AssetUnlockBasePayload;
use dashcore::transaction::special_transaction::TransactionPayload::AssetUnlockPayloadType;
use dashcore::{QuorumHash, Script, ScriptBuf, Transaction, TxOut};
use platform_version::version::v16::PLATFORM_V16;
use platform_version::version::PlatformVersion;
use std::io;
use thiserror::Error;

const MAX_ENTRIES: usize = 8;
const MIN_SHARE_BPS: u16 = 100;
const TOTAL_SHARE_BPS: u16 = 10_000;
const COMMITMENT_DOMAIN: &[u8] = b"DashPlatform/EvoNodePayoutPolicy/v1\0";
const P2SH_SCRIPT_LEN: usize = 23;
const P2PKH_SCRIPT_LEN: usize = 25;
const MIN_OUTPUTS_BLOB_LEN: usize = 1 + 1 + P2SH_SCRIPT_LEN + 8;
const MAX_OUTPUTS_BLOB_LEN: usize = 1 + MAX_ENTRIES * (1 + P2PKH_SCRIPT_LEN + 8);

/// A registered destination and its reward share in basis points.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PayoutPolicyEntry {
    pub script: ScriptBuf,
    pub share_bps: u16,
}

/// An ordered, validated policy. The final entry receives the split remainder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PayoutPolicy(Vec<PayoutPolicyEntry>);

/// The exact fee in duffs and ordered Core outputs for a registered payout withdrawal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PayoutWithdrawal {
    pub core_fee_duffs: u32,
    pub outputs: Vec<TxOut>,
}

/// A rejected input or an internal failure during registered payout calculation.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum PayoutError {
    #[error("invalid payout entry count: {0}")]
    InvalidCount(usize),
    #[error("payout script at index {0} must be exact P2PKH or P2SH")]
    InvalidScript(usize),
    #[error("duplicate payout script at index {0}")]
    DuplicateScript(usize),
    #[error("invalid reward share at index {index}: {share_bps} basis points")]
    InvalidShare { index: usize, share_bps: u16 },
    #[error("reward shares must sum to 10000 basis points, got {0}")]
    InvalidShareSum(u32),
    #[error("gross withdrawal must be a positive whole-duff amount, got {0} credits")]
    InvalidGrossAmount(Credits),
    #[error("gross withdrawal exceeds the limit of {max_credits} credits")]
    MaximumWithdrawalExceeded { max_credits: Credits },
    #[error("invalid Core fee rate: {0} duffs per byte")]
    InvalidFeeRate(u32),
    #[error("failed to encode the Asset Unlock fee exemplar")]
    AssetUnlockEncoding,
    #[error("registered payout arithmetic overflow")]
    ArithmeticOverflow,
    #[error("Core fee of {fee_duffs} duffs consumes the gross withdrawal")]
    FeeConsumesGross { fee_duffs: u32 },
    #[error("payout output at index {index} is below the minimum of {min_duffs} duffs")]
    OutputBelowMinimum { index: usize, min_duffs: u64 },
    #[error("malformed registered payout outputs blob")]
    MalformedOutputs,
    #[error("payout outputs sum to {actual_duffs} duffs, expected {expected_duffs}")]
    InvalidOutputSum {
        actual_duffs: u64,
        expected_duffs: u64,
    },
}

impl PayoutPolicy {
    /// Makes the full reward payable to a single script.
    pub fn from_single_script(script: ScriptBuf) -> Result<Self, PayoutError> {
        Self::new(vec![PayoutPolicyEntry {
            script,
            share_bps: TOTAL_SHARE_BPS,
        }])
    }

    /// Validates the exact scripts, shares and ordering constraints.
    pub fn new(entries: Vec<PayoutPolicyEntry>) -> Result<Self, PayoutError> {
        validate_scripts(entries.iter().map(|entry| entry.script.as_script()))?;
        let mut total = 0u32;
        for (index, entry) in entries.iter().enumerate() {
            if !(MIN_SHARE_BPS..=TOTAL_SHARE_BPS).contains(&entry.share_bps) {
                return Err(PayoutError::InvalidShare {
                    index,
                    share_bps: entry.share_bps,
                });
            }
            // At most eight entries, each at most 10,000 basis points.
            total += u32::from(entry.share_bps);
        }
        if total != u32::from(TOTAL_SHARE_BPS) {
            return Err(PayoutError::InvalidShareSum(total));
        }
        Ok(Self(entries))
    }

    /// The registered entries in their original Core order.
    pub fn entries(&self) -> &[PayoutPolicyEntry] {
        &self.0
    }

    /// SHA256d commitment as raw digest bytes. The owner ID uses
    /// `ProTxHash::to_byte_array()` order. Parse Core RPC display hex with
    /// `ProTxHash::from_hex` to obtain the canonical byte order.
    pub fn commitment(&self, owner_id: &Identifier) -> [u8; 32] {
        let mut engine = sha256d::Hash::engine();
        engine.input(COMMITMENT_DOMAIN);
        engine.input(owner_id.as_bytes());
        // The policy constructor bounds the count and script lengths to one byte.
        engine.input(&[self.0.len() as u8]);
        for entry in &self.0 {
            engine.input(&[entry.script.len() as u8]);
            engine.input(entry.script.as_bytes());
            engine.input(&entry.share_bps.to_le_bytes());
        }
        sha256d::Hash::from_engine(engine).to_byte_array()
    }

    /// Exact byte size of the fully qualified Asset Unlock transaction.
    pub fn asset_unlock_size(&self) -> Result<u32, PayoutError> {
        let size = self
            .asset_unlock_fee_exemplar()
            .consensus_encode(&mut io::sink())
            .map_err(|_| PayoutError::AssetUnlockEncoding)?;
        u32::try_from(size).map_err(|_| PayoutError::ArithmeticOverflow)
    }

    fn asset_unlock_fee_exemplar(&self) -> Transaction {
        Transaction {
            version: 3,
            lock_time: 0,
            input: vec![],
            output: self
                .0
                .iter()
                .map(|entry| TxOut {
                    value: 0,
                    script_pubkey: entry.script.clone(),
                })
                .collect(),
            special_transaction_payload: Some(AssetUnlockPayloadType(AssetUnlockPayload {
                base: AssetUnlockBasePayload {
                    version: AssetUnlockPayload::STABLE_TXID_VERSION,
                    index: 0,
                    fee: 0,
                },
                request_info: AssetUnlockRequestInfo {
                    request_height: 0,
                    quorum_hash: QuorumHash::from_byte_array([0; 32]),
                },
                quorum_sig: BLSSignature::from([0; 96]),
            })),
        }
    }

    fn core_fee_duffs(&self, core_fee_per_byte: u32) -> Result<u32, PayoutError> {
        self.asset_unlock_size()?
            .checked_mul(core_fee_per_byte)
            .ok_or(PayoutError::ArithmeticOverflow)
    }

    /// Computes the policy-dependent fee and checks that each recipient clears the floor.
    /// Also validates the gross amount and fee rate for callers that have no stateless phase.
    pub fn calculate_withdrawal(
        &self,
        gross_credits: Credits,
        core_fee_per_byte: u32,
        platform_version: &PlatformVersion,
    ) -> Result<PayoutWithdrawal, PayoutError> {
        validate_withdrawal_structure(gross_credits, core_fee_per_byte, platform_version)?;
        let core_fee_duffs = self.core_fee_duffs(core_fee_per_byte)?;
        let net_duffs = (gross_credits / CREDITS_PER_DUFF)
            .checked_sub(u64::from(core_fee_duffs))
            .filter(|net| *net > 0)
            .ok_or(PayoutError::FeeConsumesGross {
                fee_duffs: core_fee_duffs,
            })?;

        let min_duffs = output_min_duffs(platform_version);
        let amounts = self.split_amounts(net_duffs)?;
        let outputs = self
            .0
            .iter()
            .zip(amounts)
            .enumerate()
            .map(|(index, (entry, value))| {
                validate_output_amount(index, value, min_duffs)?;
                Ok(TxOut {
                    value,
                    script_pubkey: entry.script.clone(),
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(PayoutWithdrawal {
            core_fee_duffs,
            outputs,
        })
    }

    /// Returns the least whole-duff gross amount in credits that satisfies every output floor.
    ///
    /// The final output's remainder can shrink at some higher amounts. Call
    /// [`Self::calculate_withdrawal`] for the exact amount before signing.
    pub fn minimum_gross_credits(
        &self,
        core_fee_per_byte: u32,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, PayoutError> {
        validate_fee_rate(core_fee_per_byte, platform_version)?;
        let fee_duffs = u64::from(self.core_fee_duffs(core_fee_per_byte)?);
        let min_duffs = output_min_duffs(platform_version);
        let max_credits = platform_version.system_limits.max_withdrawal_amount;
        let exceeds_max = PayoutError::MaximumWithdrawalExceeded { max_credits };
        let max_net = (max_credits / CREDITS_PER_DUFF)
            .checked_sub(fee_duffs)
            .ok_or(PayoutError::MaximumWithdrawalExceeded { max_credits })?;

        let (last, preceding) = self.0.split_last().ok_or(PayoutError::InvalidCount(0))?;
        let net_for_share = |duffs: u64, share_bps: u16| {
            // Both factors fit in u64 and their product fits in u128.
            (u128::from(duffs) * u128::from(TOTAL_SHARE_BPS)).div_ceil(u128::from(share_bps))
        };
        // The last output receives at most one extra duff for each preceding entry.
        let last_lower_bound = net_for_share(
            min_duffs.saturating_sub(preceding.len() as u64),
            last.share_bps,
        );
        let lower_bound = preceding
            .iter()
            .map(|entry| net_for_share(min_duffs, entry.share_bps))
            .fold(last_lower_bound.max(1), u128::max);
        // The last output can fall when multiple earlier outputs round up at once. Scan from
        // the earliest possible amount through the first guaranteed one (at most 701 amounts).
        let upper_bound = lower_bound
            .max(net_for_share(min_duffs, last.share_bps))
            .min(u128::from(max_net));
        for net in lower_bound..=upper_bound {
            let net = u64::try_from(net).map_err(|_| PayoutError::ArithmeticOverflow)?;
            if self
                .split_amounts(net)?
                .last()
                .is_some_and(|last| *last >= min_duffs)
            {
                return net
                    .checked_add(fee_duffs)
                    .and_then(|gross| gross.checked_mul(CREDITS_PER_DUFF))
                    .ok_or(PayoutError::ArithmeticOverflow);
            }
        }
        Err(exceeds_max)
    }

    fn split_amounts(&self, net_duffs: u64) -> Result<Vec<u64>, PayoutError> {
        let (_, preceding) = self.0.split_last().ok_or(PayoutError::InvalidCount(0))?;
        let mut amounts = Vec::with_capacity(self.0.len());
        let mut remainder = net_duffs;
        for entry in preceding {
            // Widen before multiplying the u64 amount by the u16 share.
            let proportional =
                u128::from(net_duffs) * u128::from(entry.share_bps) / u128::from(TOTAL_SHARE_BPS);
            let amount =
                u64::try_from(proportional).map_err(|_| PayoutError::ArithmeticOverflow)?;
            remainder = remainder
                .checked_sub(amount)
                .ok_or(PayoutError::ArithmeticOverflow)?;
            amounts.push(amount);
        }
        amounts.push(remainder);
        Ok(amounts)
    }
}

/// Validates the registered withdrawal's signed amount and Core fee rate without reading a policy.
pub fn validate_withdrawal_structure(
    gross_credits: Credits,
    core_fee_per_byte: u32,
    platform_version: &PlatformVersion,
) -> Result<(), PayoutError> {
    if gross_credits == 0 || !gross_credits.is_multiple_of(CREDITS_PER_DUFF) {
        return Err(PayoutError::InvalidGrossAmount(gross_credits));
    }
    let max_credits = platform_version.system_limits.max_withdrawal_amount;
    if gross_credits > max_credits {
        return Err(PayoutError::MaximumWithdrawalExceeded { max_credits });
    }
    validate_fee_rate(core_fee_per_byte, platform_version)
}

fn validate_fee_rate(
    core_fee_per_byte: u32,
    platform_version: &PlatformVersion,
) -> Result<(), PayoutError> {
    if platform_version
        .system_limits
        .max_core_fee_per_byte
        .is_some_and(|max| core_fee_per_byte > max)
        || !is_non_zero_fibonacci_number(u64::from(core_fee_per_byte))
    {
        return Err(PayoutError::InvalidFeeRate(core_fee_per_byte));
    }
    Ok(())
}

/// Encodes the frozen outputs and verifies they spend exactly the gross duffs less the fee
/// (`expected_net_duffs`). Use [`PayoutPolicy::calculate_withdrawal`] for admission checks.
pub fn encode_outputs(outputs: &[TxOut], expected_net_duffs: u64) -> Result<Vec<u8>, PayoutError> {
    validate_outputs(outputs, expected_net_duffs)?;
    let mut blob = Vec::with_capacity(1 + outputs.len() * (1 + P2PKH_SCRIPT_LEN + 8));
    blob.push(outputs.len() as u8);
    for output in outputs {
        blob.push(output.script_pubkey.len() as u8);
        blob.extend_from_slice(output.script_pubkey.as_bytes());
        blob.extend_from_slice(&output.value.to_le_bytes());
    }
    Ok(blob)
}

/// Decodes the exact frozen outputs and verifies their floor and expected net sum.
///
/// The format retains the PV16 output floor for withdrawals already in the queue.
pub fn decode_outputs(blob: &[u8], expected_net_duffs: u64) -> Result<Vec<TxOut>, PayoutError> {
    if !(MIN_OUTPUTS_BLOB_LEN..=MAX_OUTPUTS_BLOB_LEN).contains(&blob.len()) {
        return Err(PayoutError::MalformedOutputs);
    }
    let (&count, mut remaining) = blob.split_first().ok_or(PayoutError::MalformedOutputs)?;
    let count = usize::from(count);
    validate_count(count)?;
    let mut outputs = Vec::with_capacity(count);
    for _ in 0..count {
        let (&script_len, bytes) = remaining
            .split_first()
            .ok_or(PayoutError::MalformedOutputs)?;
        let script_len = usize::from(script_len);
        if !matches!(script_len, P2SH_SCRIPT_LEN | P2PKH_SCRIPT_LEN) {
            return Err(PayoutError::InvalidScript(outputs.len()));
        }
        let (script, tail) = bytes
            .split_at_checked(script_len)
            .ok_or(PayoutError::MalformedOutputs)?;
        let (amount, tail) = tail
            .split_first_chunk()
            .ok_or(PayoutError::MalformedOutputs)?;
        outputs.push(TxOut {
            script_pubkey: ScriptBuf::from_bytes(script.to_vec()),
            value: u64::from_le_bytes(*amount),
        });
        remaining = tail;
    }
    if !remaining.is_empty() {
        return Err(PayoutError::MalformedOutputs);
    }
    validate_outputs(&outputs, expected_net_duffs)?;
    Ok(outputs)
}

fn validate_outputs(outputs: &[TxOut], expected_net_duffs: u64) -> Result<(), PayoutError> {
    validate_scripts(
        outputs
            .iter()
            .map(|output| output.script_pubkey.as_script()),
    )?;
    // A queued blob remains valid when a later protocol changes admission limits.
    let min_duffs = output_min_duffs(&PLATFORM_V16);
    let mut total = 0u64;
    for (index, output) in outputs.iter().enumerate() {
        validate_output_amount(index, output.value, min_duffs)?;
        total = total
            .checked_add(output.value)
            .ok_or(PayoutError::ArithmeticOverflow)?;
    }
    if total != expected_net_duffs {
        return Err(PayoutError::InvalidOutputSum {
            actual_duffs: total,
            expected_duffs: expected_net_duffs,
        });
    }
    Ok(())
}

fn output_min_duffs(platform_version: &PlatformVersion) -> u64 {
    platform_version
        .system_limits
        .min_withdrawal_amount
        .div_ceil(CREDITS_PER_DUFF)
        .max(1)
}

fn validate_output_amount(index: usize, duffs: u64, min_duffs: u64) -> Result<(), PayoutError> {
    if duffs < min_duffs {
        return Err(PayoutError::OutputBelowMinimum { index, min_duffs });
    }
    Ok(())
}

fn validate_count(count: usize) -> Result<(), PayoutError> {
    if !(1..=MAX_ENTRIES).contains(&count) {
        return Err(PayoutError::InvalidCount(count));
    }
    Ok(())
}

fn validate_scripts<'a>(
    scripts: impl ExactSizeIterator<Item = &'a Script> + Clone,
) -> Result<(), PayoutError> {
    validate_count(scripts.len())?;
    for (index, script) in scripts.clone().enumerate() {
        if !(script.is_p2pkh() || script.is_p2sh()) {
            return Err(PayoutError::InvalidScript(index));
        }
        if scripts
            .clone()
            .take(index)
            .any(|previous| previous == script)
        {
            return Err(PayoutError::DuplicateScript(index));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
