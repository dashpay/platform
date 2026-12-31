//! What the proof of a claim of a fee share holding shows.

use crate::balances::credits::Credits;
use crate::data_contract::config::fee_shares::accounting::{
    ContractFeeShareHolding, FeeSharesPaidOut,
};
use crate::data_contract::document_type::action_fees::ContractFeePotLastClaim;
#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
use platform_value::Identifier;
use serde::{Deserialize, Serialize};

/// The state the proof of a `ContractFeeClaim` of the owner pot of a contract that declares
/// fee shares shows, at the block the proof is of: the claimant's balance and holding, and
/// the pot and what was paid out, which say what the holding is owed there.
///
/// It is the affected state, not evidence that the claim executed. A claim pays a holding
/// everything it is owed and leaves it settled, so right after a claim `owed` is 0. A fee that
/// reaches the pot afterwards, later in the same block or in any later one, raises what one
/// share has earned, and the same holding is owed something again. So an amount above 0 does
/// not show that the claim did not execute, and 0 does not show that it did: a holding that
/// earned nothing since an earlier claim is owed 0 as well. Whether the claim executed is
/// what the receipt of its transaction says.
///
/// No proof says how many credits one claim paid. The state before the block and this one
/// are the two ends of a block, and they are the same for a holding the block left alone
/// between its claims and for one whose shares left and came back with a fee reaching the pot
/// in between, which earned a different amount. What a holding is owed before a claim is
/// what the holding query reads.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContractFeeShareClaimState {
    /// The contract whose fee shares are claimed
    pub contract_id: Identifier,
    /// The identity that signed the claim
    pub claimant_id: Identifier,
    /// The claimant's credit balance
    pub balance: Credits,
    /// The claimant's holding of the contract's fee shares, `None` when it holds none: an
    /// identity that never held any, or one whose holding had no shares left and was removed
    /// by the claim that paid what it had unclaimed
    pub holding: Option<ContractFeeShareHolding>,
    /// The credits in the contract's owner fee pot
    pub pot_credits: Credits,
    /// What the holders of the contract's fee shares were ever paid out of the pot. With the
    /// pot it says what the pot ever took in. 128 bits: in JSON a number up to the largest
    /// integer JavaScript holds exactly, and a string above it.
    #[cfg_attr(
        feature = "json-conversion",
        serde(with = "crate::serialization::json_safe_u128")
    )]
    pub paid_out: FeeSharesPaidOut,
    /// What the holding is owed out of the pot in this state, by the accounting of
    /// [`accounting`](super::accounting), for the number of shares the verifier's contract
    /// declares: 0 without a holding, and right after a claim.
    pub owed: Credits,
    /// The last payout of the whole pot to the contract owner, from before the contract
    /// declared fee shares: `None` when there was none. A claim of a holding neither reads nor
    /// writes it. An owner who claimed the pot in the block whose update added the fee shares
    /// finds that claim here, with its block time.
    pub last_claim: Option<ContractFeePotLastClaim>,
}
