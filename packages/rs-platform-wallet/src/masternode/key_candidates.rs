//! Fresh-key candidates for a registrar update: public-only wallet provider keys
//! joined against the masternode list to report network-wide usage.

use super::list::{operator_key_holder, MasternodeListSummary};
use crate::error::PlatformWalletError;
use crate::spv::SpvRuntime;
use crate::wallet::platform_wallet::PlatformWallet;
use crate::wallet::provider_key_at_index::ProviderKeyKind;
use dashcore::hashes::hash160;

/// Upper bound on one candidates query (also re-exported by FFI).
pub const MAX_PROVIDER_KEY_CANDIDATES: u32 = 256;

/// One wallet provider key with its network-wide usage on the masternode list.
#[derive(Debug, Clone)]
pub struct ProviderKeyCandidate {
    pub index: u32,
    pub public_key_bytes: Vec<u8>,
    pub address: Option<String>,
    pub used_by: Option<[u8; 32]>,
}

/// [`provider_key_candidates`] against the live SPV masternode list. Blocking.
pub fn live_provider_key_candidates_blocking(
    wallet: &PlatformWallet,
    spv: &SpvRuntime,
    kind: ProviderKeyKind,
    count: u32,
) -> Result<Vec<ProviderKeyCandidate>, PlatformWalletError> {
    let summaries = spv
        .masternode_list_summaries_blocking()
        .ok_or(PlatformWalletError::MasternodeListUnavailable)?;
    provider_key_candidates(wallet, &summaries, kind, count)
}

/// Derive up to `count` tracked wallet keys of `kind` (`Operator` or `Voting`) and
/// join each against `summaries`. Blocking.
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
mod tests {
    use super::super::list::test_support::masternode;
    use super::super::locator::bls_public_keys;
    use super::*;
    use crate::test_support::sync_test_platform_wallet;

    #[test]
    fn should_list_tracked_window_and_join_operator_and_voting_usage() {
        let wallet = sync_test_platform_wallet();
        let op_window = wallet.provider_operator_tracked_window().unwrap();
        let vote_window = wallet.provider_voting_tracked_window().unwrap();
        for (kind, window) in [
            (ProviderKeyKind::Operator, op_window),
            (ProviderKeyKind::Voting, vote_window),
        ] {
            let list = provider_key_candidates(
                &wallet,
                &[masternode(0x44)],
                kind,
                MAX_PROVIDER_KEY_CANDIDATES,
            )
            .unwrap();
            let indices: Vec<u32> = list.iter().map(|c| c.index).collect();
            assert_eq!(indices, (0..window).collect::<Vec<_>>(), "{kind:?}");
        }

        // Operator join under both modern and legacy serializations
        let op0: [u8; 48] = wallet
            .derive_provider_key_at_index(ProviderKeyKind::Operator, 0, None, false)
            .unwrap()
            .public_key_bytes
            .try_into()
            .unwrap();
        let op1_legacy: [u8; 48] = wallet
            .derive_provider_key_at_index(ProviderKeyKind::Operator, 1, None, false)
            .unwrap()
            .legacy_public_key_bytes
            .unwrap()
            .try_into()
            .unwrap();
        let mut s_modern = masternode(0x11);
        s_modern.operator_public_key = op0;
        let mut s_legacy = masternode(0x22);
        s_legacy.operator_public_key = op1_legacy;
        let ops =
            provider_key_candidates(&wallet, &[s_modern, s_legacy], ProviderKeyKind::Operator, 3)
                .unwrap();
        assert_eq!(ops[0].used_by, Some([0x11; 32]));
        assert_eq!(ops[1].used_by, Some([0x22; 32]));
        assert_eq!(ops[2].used_by, None);
        assert!(ops[0].address.is_none() && ops[0].public_key_bytes.len() == 48);

        // Voting join by hash160
        let v0 = wallet
            .derive_provider_key_at_index(ProviderKeyKind::Voting, 0, None, false)
            .unwrap();
        let mut s_vote = masternode(0x33);
        s_vote.voting_key_id = hash160::Hash::hash(&v0.public_key_bytes).to_byte_array();
        let votes =
            provider_key_candidates(&wallet, &[s_vote], ProviderKeyKind::Voting, 2).unwrap();
        assert_eq!(votes[0].used_by, Some([0x33; 32]));
        assert_eq!(votes[1].used_by, None);
        assert!(votes[0].address.is_some() && votes[0].public_key_bytes.len() == 33);
    }

    #[test]
    fn should_handle_bounds_unsupported_kinds_and_removed_wallet() {
        let wallet = sync_test_platform_wallet();
        let summaries = [masternode(0x44)];
        for kind in [ProviderKeyKind::Owner, ProviderKeyKind::PlatformNode] {
            assert!(matches!(
                provider_key_candidates(&wallet, &summaries, kind, 1),
                Err(PlatformWalletError::InvalidParameter(_))
            ));
        }
        assert!(
            provider_key_candidates(&wallet, &summaries, ProviderKeyKind::Operator, 0)
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            provider_key_candidates(
                &wallet,
                &summaries,
                ProviderKeyKind::Operator,
                MAX_PROVIDER_KEY_CANDIDATES + 1,
            ),
            Err(PlatformWalletError::InvalidParameter(_))
        ));
        let (basic, legacy) = bls_public_keys(&[7u8; 32]).unwrap();
        assert_ne!(basic, legacy);

        // Removed wallet surfaces as WalletNotFound instead of panicking
        wallet
            .wallet_manager()
            .blocking_write()
            .remove_wallet(&wallet.wallet_id())
            .unwrap();
        assert!(matches!(
            provider_key_candidates(&wallet, &summaries, ProviderKeyKind::Operator, 3),
            Err(PlatformWalletError::WalletNotFound(_))
        ));
    }
}
