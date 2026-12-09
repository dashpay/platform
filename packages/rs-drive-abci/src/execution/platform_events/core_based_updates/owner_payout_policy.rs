use crate::error::execution::ExecutionError;
use crate::error::Error;
use dpp::dashcore::address::{NetworkUnchecked, Payload};
use dpp::dashcore::{Address, ProTxHash};
use dpp::dashcore_rpc::json::DMNPayout;
use dpp::withdrawal::payout_policy::{PayoutPolicy, PayoutPolicyEntry};

/// Converts either representation of the owner payout into the policy used for
/// both withdrawal authority and the authenticated policy store.
pub(super) fn owner_payout_policy(
    pro_tx_hash: &ProTxHash,
    payout_address: Option<&Address<NetworkUnchecked>>,
    payouts: Option<&[DMNPayout]>,
) -> Result<PayoutPolicy, Error> {
    let policy = match (payout_address, payouts) {
        (Some(address), None) => {
            PayoutPolicy::from_single_script(address.payload().script_pubkey())
        }
        (None, Some(payouts)) => PayoutPolicy::new(
            payouts
                .iter()
                .map(|payout| PayoutPolicyEntry {
                    script: payout.script.clone(),
                    share_bps: payout.reward,
                })
                .collect(),
        ),
        (None, None) => {
            return Err(ExecutionError::DashCoreBadResponseError(format!(
                "single-owner masternode {pro_tx_hash} has no payout"
            ))
            .into());
        }
        (Some(_), Some(_)) => {
            return Err(ExecutionError::DashCoreBadResponseError(format!(
                "masternode {pro_tx_hash} has both a payout address and a payout list"
            ))
            .into());
        }
    };
    policy.map_err(|error| {
        ExecutionError::DashCoreBadResponseError(format!(
            "masternode {pro_tx_hash} has an invalid payout: {error}"
        ))
        .into()
    })
}

/// TRANSFER authority remains with a sole P2PKH payout.
pub(super) fn transfer_key_hash(policy: &PayoutPolicy) -> Option<[u8; 20]> {
    let [entry] = policy.entries() else {
        return None;
    };
    Payload::from_script(entry.script.as_script())
        .ok()?
        .as_pubkey_hash()
        .map(|hash| hash.to_byte_array())
}
