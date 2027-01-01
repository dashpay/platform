//! Trait implementations for `PlatformWalletInfo`.

use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use dashcore::ephemerealdata::chain_lock::ChainLock;
use dashcore::ephemerealdata::instant_lock::InstantLock;
use dashcore::prelude::CoreBlockHeight;
use dashcore::{Address as DashAddress, OutPoint, ScriptBuf, Transaction, Txid};

use key_wallet::account::AccountType;
use key_wallet::bip32::ExtendedPubKey;
use key_wallet::managed_account::managed_account_collection::ManagedAccountCollection;
use key_wallet::transaction_checking::account_checker::TransactionCheckResult;
use key_wallet::transaction_checking::TransactionContext;
use key_wallet::transaction_checking::WalletTransactionChecker;
use key_wallet::wallet::managed_wallet_info::managed_account_operations::ManagedAccountOperations;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::{
    ApplyChainLockOutcome, Truncation, WalletInfoInterface,
};
use key_wallet::wallet::managed_wallet_info::TransactionRecord;
use key_wallet::{Network, Utxo, Wallet, WalletCoreBalance};

use super::platform_wallet::PlatformWalletInfo;

impl WalletInfoInterface for PlatformWalletInfo {
    fn from_wallet(wallet: &Wallet, birth_height: CoreBlockHeight) -> Self {
        use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;

        let inner = ManagedWalletInfo::from_wallet(wallet, birth_height);
        Self {
            core_wallet: inner,
            generation: std::sync::Arc::new(super::core::WalletGeneration::new()),
            identity_manager: super::identity::IdentityManager::new(),
            tracked_asset_locks: std::collections::BTreeMap::new(),
            observed_input_conflicts: Default::default(),
            finalized_spends: Default::default(),
            replayed_lock_spends: Default::default(),
            unsent_locks: Default::default(),
            dpns_name_states: std::collections::BTreeMap::new(),
            dashpay_backfill: Default::default(),
            rewind_barrier: Default::default(),
            tracked_collaterals: Default::default(),
            funding_issuance_floors: Default::default(),
        }
    }

    fn from_wallet_with_name(wallet: &Wallet, name: String, birth_height: CoreBlockHeight) -> Self {
        use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;

        let inner = ManagedWalletInfo::from_wallet_with_name(wallet, name, birth_height);
        Self {
            core_wallet: inner,
            generation: std::sync::Arc::new(super::core::WalletGeneration::new()),
            identity_manager: super::identity::IdentityManager::new(),
            tracked_asset_locks: std::collections::BTreeMap::new(),
            observed_input_conflicts: Default::default(),
            finalized_spends: Default::default(),
            replayed_lock_spends: Default::default(),
            unsent_locks: Default::default(),
            dpns_name_states: std::collections::BTreeMap::new(),
            dashpay_backfill: Default::default(),
            rewind_barrier: Default::default(),
            tracked_collaterals: Default::default(),
            funding_issuance_floors: Default::default(),
        }
    }

    fn network(&self) -> Network {
        self.core_wallet.network()
    }

    fn wallet_id(&self) -> [u8; 32] {
        self.core_wallet.wallet_id()
    }

    fn name(&self) -> Option<&str> {
        self.core_wallet.name()
    }

    fn set_name(&mut self, name: String) {
        self.core_wallet.set_name(name);
    }

    fn description(&self) -> Option<&str> {
        self.core_wallet.description()
    }

    fn set_description(&mut self, description: Option<String>) {
        self.core_wallet.set_description(description);
    }

    fn birth_height(&self) -> CoreBlockHeight {
        self.core_wallet.birth_height()
    }

    fn update_last_synced(&mut self, timestamp: u64) {
        self.core_wallet.update_last_synced(timestamp);
    }

    fn monitored_addresses(&self) -> Vec<DashAddress> {
        self.core_wallet.monitored_addresses()
    }

    fn monitored_script_pubkeys(&self) -> Vec<ScriptBuf> {
        self.core_wallet.monitored_script_pubkeys()
    }

    fn monitored_filter_elements(&self) -> Vec<Vec<u8>> {
        self.core_wallet.monitored_filter_elements()
    }

    fn utxos(&self) -> BTreeSet<&Utxo> {
        self.core_wallet.utxos()
    }

    fn get_spendable_utxos(&self) -> BTreeSet<&Utxo> {
        self.core_wallet.get_spendable_utxos()
    }

    fn balance(&self) -> WalletCoreBalance {
        self.core_wallet.balance()
    }

    fn update_balance(&mut self) {
        self.core_wallet.update_balance();
    }

    fn transaction_history(&self) -> Vec<&TransactionRecord> {
        self.core_wallet.transaction_history()
    }

    fn accounts_mut(&mut self) -> &mut ManagedAccountCollection {
        self.core_wallet.accounts_mut()
    }

    fn accounts(&self) -> &ManagedAccountCollection {
        self.core_wallet.accounts()
    }

    fn unrecorded_spend_heights(&self, tx: &Transaction) -> BTreeSet<u32> {
        self.core_wallet.unrecorded_spend_heights(tx)
    }

    fn immature_transactions(&self) -> Vec<Transaction> {
        self.core_wallet.immature_transactions()
    }

    fn last_processed_height(&self) -> CoreBlockHeight {
        self.core_wallet.last_processed_height()
    }

    /// Forwarded, plus the receival accounts platform inserts itself: the filter pipeline snapshots
    /// this per batch and refuses to certify a batch whose snapshot predates an account add,
    /// because the scan never tested that account's scripts (dashpay/rust-dashcore#649). The trait
    /// default is a constant `0`, which turned the guard off for every platform wallet — so a batch
    /// in flight across a contact-account registration could certify coverage the DashPay backfill
    /// record then vouched for (dashpay/platform#4302 review).
    fn account_generation(&self) -> u64 {
        self.core_wallet
            .account_generation()
            .wrapping_add(self.rewind_barrier.account_registrations())
            .wrapping_add(self.rewind_barrier.generation_base())
    }

    fn synced_height(&self) -> CoreBlockHeight {
        self.core_wallet.synced_height()
    }

    fn update_last_processed_height(&mut self, current_height: u32) {
        self.core_wallet
            .update_last_processed_height(current_height);
    }

    /// The engine's only caller is `update_wallet_synced_height`, which emits
    /// a `SyncHeightAdvanced` straight after this returns, under the same
    /// manager write lock — so this is where emissions are counted for the
    /// [`RewindBarrier`](crate::changeset::core_bridge::RewindBarrier).
    /// Platform code that moves the cursor calls `core_wallet` directly and
    /// emits nothing.
    fn update_synced_height(&mut self, current_height: u32) {
        self.rewind_barrier.note_emitted();
        self.core_wallet.update_synced_height(current_height);
    }

    /// Forwarded, then noted like any other in-memory rewind (see
    /// `note_in_memory_rewind`) when it lowered the scan cursor: a store that
    /// cannot follow a fork still holds the replaced branch's cursor, and one
    /// that can follows it only once the event is drained. A refused truncation
    /// changes nothing and notes nothing.
    fn truncate_above(&mut self, height: CoreBlockHeight) -> Result<Truncation, key_wallet::Error> {
        let before = self.core_wallet.metadata.synced_height;
        let truncation = self.core_wallet.truncate_above(height)?;
        self.rewind_barrier.note_truncated();
        self.note_in_memory_rewind(before);
        Ok(truncation)
    }

    fn matured_coinbase_records(
        &self,
        old_height: CoreBlockHeight,
        new_height: CoreBlockHeight,
    ) -> Vec<TransactionRecord> {
        self.core_wallet
            .matured_coinbase_records(old_height, new_height)
    }

    fn mark_instant_send_utxos(&mut self, txid: &Txid, lock: &InstantLock) -> bool {
        // Restore confirmed context for older key-wallet versions that replaced it with
        // InstantSend. The chain lock proves the block, not the instant lock. Now a no-op with
        // rust-dashcore#1037; removal tracked in #5430.
        let confirmed: BTreeMap<_, _> = self
            .core_wallet
            .accounts
            .all_accounts()
            .into_iter()
            .filter_map(|account| account.transactions().get(txid))
            .filter(|record| record.is_confirmed())
            .map(|record| (record.account_type, record.context.clone()))
            .collect();
        let changed = self.core_wallet.mark_instant_send_utxos(txid, lock);
        // key-wallet names no transaction that the lock beats, and reports no change for a lock on
        // one that is in a block already.
        let accounts = self.core_wallet.accounts.all_accounts();
        let locked = accounts.iter().find_map(|it| it.transactions().get(txid));
        if let Some(locked) = locked {
            let sends = self.generation.sends_in_flight();
            sends.note_locked(&locked.transaction);
        }
        if confirmed.is_empty() {
            return changed;
        }
        for mut account in self.core_wallet.accounts.all_accounts_mut() {
            let Some(record) = account.transactions_mut().get_mut(txid) else {
                continue;
            };
            if let Some(context) = confirmed.get(&record.account_type) {
                record.update_context(context.clone());
            }
        }
        changed
    }

    fn last_applied_chain_lock(&self) -> Option<&ChainLock> {
        self.core_wallet.last_applied_chain_lock()
    }

    /// Before forwarding, keeps what the records the ChainLock is about to
    /// drop spent — see [`PlatformWalletInfo::finalized_spends`].
    fn apply_chain_lock(&mut self, chain_lock: ChainLock) -> ApplyChainLockOutcome {
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;

        let cl_height = chain_lock.block_height;
        if DROPS_FINALIZED_RECORDS {
            let promoted = self
                .core_wallet
                .accounts
                .all_accounts()
                .into_iter()
                .filter_map(|account| account.as_funds())
                .flat_map(|funds| funds.transactions().values())
                .filter(|record| match &record.context {
                    TransactionContext::InBlock(info) => info.height() <= cl_height,
                    _ => false,
                });
            self.finalized_spends.extend(owned_spends(promoted));
        }
        let outcome = self.core_wallet.apply_chain_lock(chain_lock);
        let total_promoted: usize = outcome.locked_transactions.values().map(|v| v.len()).sum();
        tracing::debug!(
            cl_height,
            total_promoted,
            accounts_with_promotions = outcome.locked_transactions.len(),
            metadata_advanced = outcome.metadata_advanced,
            "apply_chain_lock delegated"
        );
        outcome
    }

    /// During the initial sync dash-spv holds chainlocks back and passes on
    /// only their heights. The trait default ignores them, which would leave
    /// the inner wallet's observed spends unpruned until the sync completes;
    /// forwarded, they are pruned as the sync goes.
    fn note_chain_lock_height(&mut self, height: CoreBlockHeight) {
        self.core_wallet.note_chain_lock_height(height);
    }
}

const DROPS_FINALIZED_RECORDS: bool = cfg!(not(feature = "keep-finalized-transactions"));

fn owned_spends<'a, I>(records: I) -> impl Iterator<Item = OutPoint> + 'a
where
    I: IntoIterator<Item = &'a TransactionRecord>,
    I::IntoIter: 'a,
{
    records
        .into_iter()
        .filter(|record| !record.account_type.is_contact_owned())
        .flat_map(|record| {
            record.input_details.iter().filter_map(|detail| {
                record
                    .transaction
                    .input
                    .get(detail.index as usize)
                    .map(|input| input.previous_output)
            })
        })
}

#[async_trait]
impl WalletTransactionChecker for PlatformWalletInfo {
    async fn check_core_transaction(
        &mut self,
        tx: &Transaction,
        context: TransactionContext,
        wallet: &mut Wallet,
        update_state: bool,
        update_balance: bool,
    ) -> TransactionCheckResult {
        let locked = matches!(context, TransactionContext::InstantSend(_));
        let in_a_block = matches!(
            context,
            TransactionContext::InBlock(_) | TransactionContext::InChainLockedBlock(_)
        );
        // TODO: some logic must here - restore
        let mut result = self
            .core_wallet
            .check_core_transaction(tx, context, wallet, update_state, update_balance)
            .await;
        if update_state {
            self.lock_arrived_tracked_collaterals(tx, &mut result);
            if in_a_block {
                self.lock_named_collateral(tx, &mut result);
            }
            // A winner in a block sweeps as well, but that block can still be replaced.
            if locked {
                let sends = self.generation.sends_in_flight();
                sends.note_swept(&result.swept_transactions, tx.txid());
                sends.note_locked(tx);
            }
        }
        if DROPS_FINALIZED_RECORDS && update_state && result.is_relevant {
            self.finalized_spends.extend(owned_spends(
                result
                    .new_records
                    .iter()
                    .chain(&result.updated_records)
                    .filter(|record| record.context.is_chain_locked()),
            ));
        }
        result
    }
}

impl ManagedAccountOperations for PlatformWalletInfo {
    fn add_managed_account(
        &mut self,
        wallet: &Wallet,
        account_type: AccountType,
    ) -> key_wallet::Result<()> {
        let before = self.core_wallet.metadata.synced_height;
        let added = self.core_wallet.add_managed_account(wallet, account_type);
        self.note_in_memory_rewind(before);
        added
    }

    fn add_managed_account_from_xpub(
        &mut self,
        account_type: AccountType,
        account_xpub: ExtendedPubKey,
    ) -> key_wallet::Result<()> {
        let before = self.core_wallet.metadata.synced_height;
        let added = self
            .core_wallet
            .add_managed_account_from_xpub(account_type, account_xpub);
        self.note_in_memory_rewind(before);
        added
    }

    #[cfg(feature = "bls")]
    fn add_managed_bls_account(
        &mut self,
        wallet: &Wallet,
        account_type: AccountType,
    ) -> key_wallet::Result<()> {
        let before = self.core_wallet.metadata.synced_height;
        let added = self
            .core_wallet
            .add_managed_bls_account(wallet, account_type);
        self.note_in_memory_rewind(before);
        added
    }

    #[cfg(feature = "bls")]
    fn add_managed_bls_account_from_public_key(
        &mut self,
        account_type: AccountType,
        bls_public_key: [u8; 48],
    ) -> key_wallet::Result<()> {
        let before = self.core_wallet.metadata.synced_height;
        let added = self
            .core_wallet
            .add_managed_bls_account_from_public_key(account_type, bls_public_key);
        self.note_in_memory_rewind(before);
        added
    }

    #[cfg(feature = "eddsa")]
    fn add_managed_eddsa_account(
        &mut self,
        wallet: &Wallet,
        account_type: AccountType,
    ) -> key_wallet::Result<()> {
        let before = self.core_wallet.metadata.synced_height;
        let added = self
            .core_wallet
            .add_managed_eddsa_account(wallet, account_type);
        self.note_in_memory_rewind(before);
        added
    }

    #[cfg(feature = "eddsa")]
    fn add_managed_eddsa_account_from_public_key(
        &mut self,
        account_type: AccountType,
        ed25519_public_key: [u8; 32],
    ) -> key_wallet::Result<()> {
        let before = self.core_wallet.metadata.synced_height;
        let added = self
            .core_wallet
            .add_managed_eddsa_account_from_public_key(account_type, ed25519_public_key);
        self.note_in_memory_rewind(before);
        added
    }
}

impl PlatformWalletInfo {
    /// key-wallet lowers the scan cursor on its own: an account add rewinds it to just below wallet
    /// birth (the new account has no filter coverage), a chain truncation to the fork height.
    /// An account add emits nothing, and a truncation reaches the store later, or not at all where
    /// the store cannot follow one, so treat both like any other in-memory rewind: advances
    /// emitted before it must not be stored after it, and the next DashPay backfill record round
    /// owes the host the lowered cursor — otherwise a round could store coverage beside a host
    /// cursor that never came down.
    pub(crate) fn note_in_memory_rewind(&mut self, before: u32) {
        let after = self.core_wallet.metadata.synced_height;
        if after < before {
            self.rewind_barrier.arm();
            let epoch = self.rewind_barrier.epoch();
            self.dashpay_backfill.owe_cursor(after, epoch);
        }
    }
}

impl std::fmt::Debug for PlatformWalletInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlatformWalletInfo")
            .field("wallet_id", &hex::encode(self.core_wallet.wallet_id()))
            .field("identity_count", &self.identity_manager.identity_count())
            .finish()
    }
}

#[cfg(test)]
mod tests;
