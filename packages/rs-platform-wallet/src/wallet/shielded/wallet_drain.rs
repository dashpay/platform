//! Read-only quote for pooled Core -> Shielded drains.

use std::collections::HashSet;
use std::sync::Arc;

use dashcore::blockdata::transaction::special_transaction::asset_lock::AssetLockPayload;
use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
use dashcore::{PubkeyHash, ScriptBuf, TxOut};
use dpp::balances::credits::CREDITS_PER_DUFF;
use key_wallet::wallet::managed_wallet_info::coin_selection::{SelectionError, SelectionStrategy};
use key_wallet::wallet::managed_wallet_info::transaction_builder::BuilderError;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

use crate::error::PlatformWalletError;
use crate::wallet::asset_lock::{
    max_asset_lock_inputs, AssetLockOperationContext, AssetLockOperationRegistration,
    AssetLockOperationSnapshot,
};
use crate::wallet::core::{core_transaction_builder, resolved_funding_accounts};
use crate::wallet::PlatformWallet;
use crate::ASSET_LOCK_FUNDING_SOURCES;

use super::fund_from_asset_lock::shield_from_asset_lock_num_actions;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalletDrainPreviewStatus {
    Ready,
    InsufficientFunds,
    InputLimitMayBeExceeded,
}

/// Optimistic read-only preview (does not reserve, sign, or consume addresses;
/// may count inputs held by other operations). Passing `estimated_lock_duffs`
/// as the drain's minimum lock value rejects any drain delivering less before broadcast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalletDrainPreview {
    pub status: WalletDrainPreviewStatus,
    pub candidate_input_count: usize,
    pub candidate_balance_duffs: u64,
    pub pool_fee_credits: u64,
    pub estimated_l1_fee_duffs: Option<u64>,
    pub estimated_recipient_credits: Option<u64>,
    /// Candidate balance minus estimated L1 fee; `None` if fee sizing failed.
    pub estimated_lock_duffs: Option<u64>,
}

impl PlatformWallet {
    /// Make a queued drain visible to status readers before spawning its worker.
    pub fn register_wallet_drain_operation(
        &self,
        operation: Arc<AssetLockOperationContext>,
    ) -> AssetLockOperationRegistration {
        self.asset_locks.register_wallet_drain_operation(operation)
    }

    /// Inspect durable/live/active status only; never touches network or shield guard.
    pub async fn shielded_wallet_drain_operation_status(
        &self,
        operation_id: [u8; 16],
    ) -> Result<AssetLockOperationSnapshot, PlatformWalletError> {
        self.asset_locks
            .wallet_drain_operation_status(operation_id)
            .await
    }

    pub async fn shielded_wallet_drain_preview(
        &self,
        account_index: u32,
        dummy_outputs: usize,
    ) -> Result<WalletDrainPreview, PlatformWalletError> {
        let pool_fee_credits = Self::shield_from_asset_lock_pool_fee(
            shield_from_asset_lock_num_actions(dummy_outputs),
            self.sdk.version(),
        )?;
        let (candidates, height) = {
            let manager = self.wallet_manager.read().await;
            let (wallet, info) =
                manager
                    .get_wallet_and_info(&self.wallet_id())
                    .ok_or_else(|| {
                        PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id()))
                    })?;
            let height = info.core_wallet.last_processed_height();
            let accounts = &info.core_wallet.accounts;
            let funding = resolved_funding_accounts(
                accounts,
                wallet,
                &ASSET_LOCK_FUNDING_SOURCES,
                account_index,
                false,
            )?;
            let mut seen = HashSet::new();
            let candidates = funding
                .iter()
                .filter_map(|a| accounts.funds_account(a))
                .flat_map(|a| a.utxos.values())
                .filter(|u| (u.is_confirmed || u.is_instantlocked) && u.is_spendable(height))
                .filter(|u| seen.insert(u.outpoint))
                .cloned()
                .collect::<Vec<_>>();
            (candidates, height)
        };
        let candidate_balance_duffs = candidates.iter().try_fold(0u64, |acc, input| {
            acc.checked_add(input.value()).ok_or_else(|| {
                PlatformWalletError::AssetLockTransaction(
                    "wallet drain candidate balance overflows duffs".into(),
                )
            })
        })?;
        let mut preview = WalletDrainPreview {
            status: WalletDrainPreviewStatus::InsufficientFunds,
            candidate_input_count: candidates.len(),
            candidate_balance_duffs,
            pool_fee_credits,
            estimated_l1_fee_duffs: None,
            estimated_recipient_credits: None,
            estimated_lock_duffs: None,
        };
        // Core relay and Platform instant-lock consensus cap asset-lock inputs tighter than standard txs.
        if candidates.len() > max_asset_lock_inputs(self.sdk.version()) {
            preview.status = WalletDrainPreviewStatus::InputLimitMayBeExceeded;
            return Ok(preview);
        }
        let built = core_transaction_builder()
            .set_current_height(height)
            .set_selection_strategy(SelectionStrategy::All)
            .require_final_inputs()
            .set_special_payload(TransactionPayload::AssetLockPayloadType(
                AssetLockPayload::new(vec![TxOut {
                    value: 0,
                    script_pubkey: ScriptBuf::new_p2pkh(&PubkeyHash::all_zeros()),
                }]),
            ))
            .add_inputs(candidates)
            .build_unsigned_reserved();
        match built {
            Ok((_, fee, _)) => {
                preview.estimated_l1_fee_duffs = Some(fee);
                let lock_duffs = candidate_balance_duffs.checked_sub(fee);
                preview.estimated_lock_duffs = lock_duffs;
                preview.estimated_recipient_credits = lock_duffs
                    .and_then(|d| d.checked_mul(CREDITS_PER_DUFF))
                    .and_then(|c| c.checked_sub(pool_fee_credits))
                    .filter(|c| *c > 0);
                if preview.estimated_recipient_credits.is_some() {
                    preview.status = WalletDrainPreviewStatus::Ready;
                }
            }
            Err(BuilderError::TooManyInputs { .. }) => {
                preview.status = WalletDrainPreviewStatus::InputLimitMayBeExceeded;
            }
            Err(
                BuilderError::InsufficientFunds { .. }
                | BuilderError::NoInputs
                | BuilderError::CoinSelection(
                    SelectionError::NoUtxosAvailable | SelectionError::InsufficientFunds { .. },
                ),
            ) => {}
            Err(e) => {
                return Err(PlatformWalletError::AssetLockTransaction(format!(
                    "wallet drain preview failed: {e}"
                )))
            }
        }
        Ok(preview)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use key_wallet::account::StandardAccountType;
    use key_wallet::bip32::ChildIndex;

    use super::super::test_kit::mock_testnet_sdk;
    use super::super::viewing_key_bind_tests::wallet_from_mgr;
    use super::{WalletDrainPreviewStatus as S, *};
    use crate::test_support::{
        funded_wallet_manager_with_contact, funded_wallet_manager_with_outputs,
    };
    use crate::wallet::persister::NoPlatformPersistence;

    async fn with_outputs(outputs: &[u64]) -> PlatformWallet {
        let (mgr, id, gen, _) =
            funded_wallet_manager_with_outputs(StandardAccountType::BIP44Account, outputs).await;
        wallet_from_mgr(
            Arc::new(mock_testnet_sdk()),
            mgr,
            id,
            gen,
            Arc::new(NoPlatformPersistence),
        )
    }

    #[tokio::test]
    async fn should_quote_fees_limits_and_filter_nonfinal_or_locked_inputs() {
        let w = with_outputs(&[100_000, 200_000]).await;
        let snap_core = || async {
            format!(
                "{:?}",
                w.wallet_manager
                    .read()
                    .await
                    .get_wallet_info(&w.wallet_id())
                    .unwrap()
                    .core_wallet
            )
        };
        let before = snap_core().await;
        let q = w.shielded_wallet_drain_preview(0, 0).await.unwrap();
        let fee = q.estimated_l1_fee_duffs.unwrap();
        assert_eq!(
            (q.status, q.candidate_balance_duffs, q.candidate_input_count),
            (S::Ready, 300_000, 2)
        );
        assert_eq!(q.estimated_lock_duffs, Some(300_000 - fee));
        assert_eq!(
            q.estimated_recipient_credits,
            Some((300_000 - fee) * CREDITS_PER_DUFF - q.pool_fee_credits)
        );
        assert_eq!(w.shielded_wallet_drain_preview(0, 0).await.unwrap(), q);
        assert_eq!(before, snap_core().await, "preview must not mutate state");

        let tiny = with_outputs(&[1])
            .await
            .shielded_wallet_drain_preview(0, 0)
            .await
            .unwrap();
        assert_eq!(tiny.status, S::InsufficientFunds);
        let big = with_outputs(&vec![10_000; 101])
            .await
            .shielded_wallet_drain_preview(0, 0)
            .await
            .unwrap();
        assert_eq!(
            (big.status, big.candidate_input_count),
            (S::InputLimitMayBeExceeded, 101)
        );
        assert!(big.estimated_l1_fee_duffs.is_none() && big.estimated_recipient_credits.is_none());
        assert_eq!(big.estimated_lock_duffs, None);

        let w = with_outputs(&[100_000, 200_000, 300_000]).await;
        {
            let mut mgr = w.wallet_manager.write().await;
            let accts = &mut mgr
                .get_wallet_info_mut(&w.wallet_id())
                .unwrap()
                .core_wallet
                .accounts;
            for u in accts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .unwrap()
                .utxos
                .values_mut()
            {
                if u.value() == 200_000 {
                    (u.is_confirmed, u.is_instantlocked) = (false, false);
                }
                if u.value() == 300_000 {
                    u.is_locked = true;
                }
            }
        }
        let q = w.shielded_wallet_drain_preview(0, 0).await.unwrap();
        assert_eq!(
            (q.candidate_input_count, q.candidate_balance_duffs),
            (1, 100_000)
        );
    }

    #[tokio::test]
    async fn should_wallet_drain_preview_include_dashpay_and_newly_final_funds() {
        let (mgr, id, gen, _, _) = funded_wallet_manager_with_contact(&[100_000], &[200_000]).await;
        let w = wallet_from_mgr(
            Arc::new(mock_testnet_sdk()),
            mgr.clone(),
            id,
            gen,
            Arc::new(NoPlatformPersistence),
        );
        assert_eq!(
            w.shielded_wallet_drain_preview(0, 0)
                .await
                .unwrap()
                .candidate_balance_duffs,
            300_000
        );
        for (conf, ilock, exp) in [(false, false, 100_000), (false, true, 300_000)] {
            {
                let mut m = mgr.write().await;
                for acc in m
                    .get_wallet_info_mut(&id)
                    .unwrap()
                    .core_wallet
                    .accounts
                    .dashpay_receival_accounts
                    .values_mut()
                {
                    for u in acc.utxos.values_mut() {
                        (u.is_confirmed, u.is_instantlocked) = (conf, ilock);
                    }
                }
            }
            assert_eq!(
                w.shielded_wallet_drain_preview(0, 0)
                    .await
                    .unwrap()
                    .candidate_balance_duffs,
                exp
            );
        }
    }
}
