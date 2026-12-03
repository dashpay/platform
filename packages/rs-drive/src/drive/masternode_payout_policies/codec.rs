use dpp::dashcore::ScriptBuf;
use dpp::withdrawal::payout_policy::{PayoutPolicy, PayoutPolicyEntry};

#[cfg(feature = "server")]
pub(super) fn encode_policy(policy: &PayoutPolicy) -> Vec<u8> {
    let mut encoded = vec![0, policy.entries().len() as u8];
    for entry in policy.entries() {
        encoded.push(entry.script.len() as u8);
        encoded.extend_from_slice(entry.script.as_bytes());
        encoded.extend_from_slice(&entry.share_bps.to_le_bytes());
    }
    encoded
}

pub(crate) fn decode_policy(bytes: &[u8]) -> Result<PayoutPolicy, String> {
    let [0, count, remaining @ ..] = bytes else {
        return Err("unknown or missing payout policy encoding version".into());
    };
    let mut remaining = remaining;
    if !(1..=8).contains(count) {
        return Err("invalid payout policy entry count".into());
    }
    let mut entries = Vec::with_capacity(usize::from(*count));
    for _ in 0..*count {
        let Some((&length @ (23 | 25), bytes)) = remaining.split_first() else {
            return Err("invalid payout policy script length".into());
        };
        let Some((script, bytes)) = bytes.split_at_checked(usize::from(length)) else {
            return Err("truncated payout policy script".into());
        };
        let Some((share_bps, bytes)) = bytes.split_first_chunk() else {
            return Err("truncated payout policy share".into());
        };
        entries.push(PayoutPolicyEntry {
            script: ScriptBuf::from_bytes(script.to_vec()),
            share_bps: u16::from_le_bytes(*share_bps),
        });
        remaining = bytes;
    }
    if !remaining.is_empty() {
        return Err("trailing bytes in payout policy".into());
    }
    PayoutPolicy::new(entries).map_err(|error| error.to_string())
}
