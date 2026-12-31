//! Read-only quote for pooled Core → Shielded drains.

use crate::WalletResult;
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
use super::operations::learn_network_version;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalletDrainPreviewStatus {
    Ready,
    InsufficientFunds,
    InputLimitMayBeExceeded,
}

/// Optimistic preview: the account reservation sets are private to key-wallet, so other operations'
/// reserved inputs may be counted. It never reserves, signs or consumes a change/funding address. A
/// caller confirms both `estimated_lock_duffs` and `estimated_recipient_credits` as minima.
/// A smaller lock or a lower payout after repricing is refused before Core broadcast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalletDrainPreview {
    pub status: WalletDrainPreviewStatus,
    pub candidate_input_count: usize,
    pub candidate_balance_duffs: u64,
    pub pool_fee_credits: u64,
    pub estimated_l1_fee_duffs: Option<u64>,
    pub estimated_recipient_credits: Option<u64>,
    /// The asset-lock value the drain would carry: the candidate balance less
    /// the estimated L1 fee. `None` when the fee could not be sized.
    pub estimated_lock_duffs: Option<u64>,
}

impl PlatformWallet {
    /// Make a queued drain visible to status readers before spawning its worker.
    pub fn register_wallet_drain_operation(
        &self,
        operation: Arc<AssetLockOperationContext>,
    ) -> AssetLockOperationRegistration {
        self.asset_locks()
            .register_wallet_drain_operation(operation)
    }

    /// Durable row, live row and active context only. Never touches the
    /// network and never waits on the shield guard.
    pub async fn shielded_wallet_drain_operation_status(
        &self,
        operation_id: [u8; 16],
    ) -> WalletResult<AssetLockOperationSnapshot> {
        self.asset_locks()
            .wallet_drain_operation_status(operation_id)
            .await
    }

    /// What a drain of the whole transparent balance into the shielded pool would lock and give,
    /// reserving and sending nothing. Its fees are those of the network's protocol version, which
    /// it learns first when no proved answer has shown it ([`learn_network_version`]).
    pub async fn shielded_wallet_drain_preview(
        &self,
        account_index: u32,
        dummy_outputs: usize,
    ) -> WalletResult<WalletDrainPreview> {
        learn_network_version(&self.core().sdk).await;
        let platform_version = self.core().sdk.version();
        let pool_fee_credits = Self::lock_floor_fee(
            shield_from_asset_lock_num_actions(dummy_outputs),
            None,
            platform_version,
        )?;
        let (candidates, height) = {
            let state = self.ledger().read().await?;
            let (wallet, info) = state.wallet_and_info();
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
                .filter_map(|account| accounts.funds_account(account))
                .flat_map(|account| account.utxos.values())
                .filter(|utxo| {
                    (utxo.is_confirmed || utxo.is_instantlocked) && utxo.is_spendable(height)
                })
                .filter(|utxo| seen.insert(utxo.outpoint))
                .cloned()
                .collect::<Vec<_>>();
            (candidates, height)
        };
        let candidate_balance_duffs = candidates.iter().try_fold(0u64, |total, input| {
            total.checked_add(input.value()).ok_or_else(|| {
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
        // Dash Core relays at most `max_asset_lock_transaction_inputs` (100)
        // asset-lock inputs and Platform consensus holds an instant proof to
        // the same bound — tighter than the builder's standard-transaction
        // limit — so report it before sizing the payload.
        if candidates.len() > max_asset_lock_inputs(platform_version) {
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
                let recipient = lock_duffs
                    .and_then(|duffs| duffs.checked_mul(CREDITS_PER_DUFF))
                    .and_then(|credits| {
                        let quote = Self::solve_lock(
                            credits,
                            shield_from_asset_lock_num_actions(dummy_outputs),
                            &Self::fallback_proof(),
                            None,
                            platform_version,
                        )
                        .ok()?;
                        preview.pool_fee_credits = quote.fee;
                        Some(quote.amount)
                    })
                    .filter(|credits| *credits > 0);
                preview.estimated_recipient_credits = recipient;
                if recipient.is_some() {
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
            Err(error) => {
                return Err(PlatformWalletError::AssetLockTransaction(format!(
                    "wallet drain preview failed: {error}"
                )))
            }
        }
        Ok(preview)
    }
}

#[cfg(test)]
mod tests;
