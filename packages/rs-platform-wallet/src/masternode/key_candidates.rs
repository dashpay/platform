//! Fresh-key candidates for a registrar update: the wallet's provider keys
//! by index, each joined against the masternode list so "unused" means
//! unused network-wide — for operator keys that is a consensus requirement
//! (they are unique across the list), for voting keys a courtesy default.
//!
//! Public-only derivation from the account xpubs; no seed is touched, which
//! is also why only the secp/BLS families are supported here — Ed25519
//! platform-node keys derive hardened and would need the seed.

use dashcore::hashes::hash160;

/// Upper bound on one candidates query. Far above any realistic provider
/// pool, and small enough that `count` can never drive an allocation
/// failure — the FFI re-exports the same value for hosts.
pub const MAX_PROVIDER_KEY_CANDIDATES: u32 = 256;

use super::list::{operator_key_holder, MasternodeListSummary};
use crate::error::PlatformWalletError;
use crate::spv::SpvRuntime;
use crate::wallet::platform_wallet::PlatformWallet;
use crate::wallet::provider_key_at_index::ProviderKeyKind;

/// One wallet provider key, with its network-wide usage.
#[derive(Debug, Clone)]
pub struct ProviderKeyCandidate {
    /// Index within the provider pool.
    pub index: u32,
    /// Modern-serialization public key bytes: 48 for a BLS operator key,
    /// 33 for a compressed secp voting key.
    pub public_key_bytes: Vec<u8>,
    /// P2PKH address (voting keys only — BLS keys have no address form).
    pub address: Option<String>,
    /// proTxHash (wire order) of the masternode-list entry currently using
    /// this key, when one does.
    pub used_by: Option<[u8; 32]>,
}

/// [`provider_key_candidates`] against the live masternode list — the
/// operation a host asks for.
///
/// Fails with [`PlatformWalletError::MasternodeListUnavailable`] while the
/// list does not follow the chain: without it a key's usage is unknown, not
/// "unused", and an operator key already on the list is refused by
/// consensus. A list restored from disk while sync catches up does not count.
///
/// Blocking, and panics on an async runtime worker, like
/// [`provider_key_candidates`].
pub fn live_provider_key_candidates_blocking(
    wallet: &PlatformWallet,
    spv: &SpvRuntime,
    kind: ProviderKeyKind,
    count: u32,
) -> Result<Vec<ProviderKeyCandidate>, PlatformWalletError> {
    let summaries = spv.current_masternode_list_summaries_blocking()?;
    provider_key_candidates(wallet, &summaries, kind, count)
}

/// Derive up to the first `count` keys of `kind` and join each against the
/// list. Only indices a registrar update accepts are listed: the wallet's
/// tracked operator window
/// ([`PlatformWallet::provider_operator_tracked_window`]) or its registered
/// voting pool ([`PlatformWallet::provider_voting_tracked_window`]). A
/// `count` past that window returns the whole window.
///
/// Supports [`ProviderKeyKind::Operator`] (matched against entry operator
/// keys under both serializations) and [`ProviderKeyKind::Voting`] (hash160
/// matched against entry voting key ids); other kinds are refused — owner
/// keys are immutable and never candidates, platform-node keys need the
/// seed.
///
/// Blocking, like
/// [`wallet_masternodes_blocking`](crate::PlatformWalletManager::wallet_masternodes_blocking):
/// every derivation takes the wallet-manager lock via tokio's
/// `blocking_read`, so call this from a plain or blocking thread — from
/// async code, wrap it in `tokio::task::spawn_blocking`.
///
/// # Panics
/// Called on an async runtime worker with a supported kind — tokio's
/// `blocking_read` panics in an asynchronous execution context, even
/// uncontended, instead of returning an error.
pub fn provider_key_candidates(
    wallet: &PlatformWallet,
    summaries: &[MasternodeListSummary],
    kind: ProviderKeyKind,
    count: u32,
) -> Result<Vec<ProviderKeyCandidate>, PlatformWalletError> {
    if !matches!(kind, ProviderKeyKind::Operator | ProviderKeyKind::Voting) {
        return Err(PlatformWalletError::InvalidParameter(
            "key candidates are available for operator and voting keys only".to_string(),
        ));
    }
    if count > MAX_PROVIDER_KEY_CANDIDATES {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "at most {MAX_PROVIDER_KEY_CANDIDATES} key candidates can be listed per call, \
             {count} were requested"
        )));
    }

    // A registrar update refuses an index outside this window, so a key
    // past it is not a candidate.
    let window = match kind {
        ProviderKeyKind::Operator => wallet.provider_operator_tracked_window()?,
        _ => wallet.provider_voting_tracked_window()?,
    };
    let count = count.min(window);

    let mut candidates = Vec::with_capacity(count as usize);
    for index in 0..count {
        let derived = wallet.derive_provider_key_at_index(kind, index, None, false)?;
        let used_by = match kind {
            ProviderKeyKind::Operator => derived
                .operator_key_forms()
                .and_then(|(basic, legacy)| operator_key_holder(summaries, &basic, legacy.as_ref()))
                .map(|entry| entry.pro_tx_hash),
            ProviderKeyKind::Voting => {
                let key_id = hash160::Hash::hash(&derived.public_key_bytes).to_byte_array();
                summaries
                    .iter()
                    .find(|entry| entry.voting_key_id == key_id)
                    .map(|entry| entry.pro_tx_hash)
            }
            _ => unreachable!("kind validated above"),
        };
        candidates.push(ProviderKeyCandidate {
            index,
            public_key_bytes: derived.public_key_bytes,
            address: derived.address,
            used_by,
        });
    }
    Ok(candidates)
}

#[cfg(test)]
mod tests;
