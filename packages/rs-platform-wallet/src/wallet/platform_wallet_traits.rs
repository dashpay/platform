//! Trait implementations for `PlatformWalletInfo`.
//!
//! Implements [`WalletInfoInterface`], [`WalletTransactionChecker`], and
//! [`ManagedAccountOperations`] by delegating to the inner `ManagedWalletInfo`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use dashcore::ephemerealdata::chain_lock::ChainLock;
use dashcore::ephemerealdata::instant_lock::InstantLock;
use dashcore::prelude::CoreBlockHeight;
use dashcore::{Address as DashAddress, OutPoint, ScriptBuf, Transaction, Txid};
use key_wallet::account::AccountType;
use key_wallet::bip32::ExtendedPubKey;
use key_wallet::managed_account::managed_account_collection::ManagedAccountCollection;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::transaction_checking::account_checker::TransactionCheckResult;
use key_wallet::transaction_checking::{TransactionContext, WalletTransactionChecker};
use key_wallet::wallet::managed_wallet_info::managed_account_operations::ManagedAccountOperations;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::{
    ApplyChainLockOutcome, Truncation, WalletInfoInterface,
};
use key_wallet::wallet::managed_wallet_info::{ManagedWalletInfo, TransactionRecord};
use key_wallet::{Network, Utxo, Wallet, WalletCoreBalance};

use super::core::WalletGeneration;
use super::identity::IdentityManager;
use super::platform_wallet::PlatformWalletInfo;

macro_rules! delegate_core {
    ($(
        fn $name:ident(&self $(, $arg:ident : $ty:ty)*) -> $ret:ty;
    )*) => {
        $(
            fn $name(&self $(, $arg: $ty)*) -> $ret {
                self.core_wallet.$name($($arg),*)
            }
        )*
    };
    (mut $(
        fn $name:ident(&mut self $(, $arg:ident : $ty:ty)*) $(-> $ret:ty)?;
    )*) => {
        $(
            fn $name(&mut self $(, $arg: $ty)*) $(-> $ret)? {
                self.core_wallet.$name($($arg),*)
            }
        )*
    };
}

impl PlatformWalletInfo {
    /// Construct a fresh `PlatformWalletInfo` wrapping `core_wallet` with a new
    /// [`WalletGeneration`].
    pub(crate) fn from_core(core_wallet: ManagedWalletInfo) -> Self {
        Self::with_generation(core_wallet, Arc::new(WalletGeneration::new()))
    }

    /// Construct a fresh `PlatformWalletInfo` wrapping `core_wallet` and an
    /// explicit [`WalletGeneration`].
    pub(crate) fn with_generation(
        core_wallet: ManagedWalletInfo,
        generation: Arc<WalletGeneration>,
    ) -> Self {
        Self {
            core_wallet,
            generation,
            identity_manager: IdentityManager::new(),
            tracked_asset_locks: BTreeMap::new(),
            observed_input_conflicts: Default::default(),
            finalized_spends: Default::default(),
            dpns_name_states: BTreeMap::new(),
            dashpay_backfill: Default::default(),
            rewind_barrier: Default::default(),
            tracked_collaterals: Default::default(),
            funding_issuance_floors: Default::default(),
        }
    }

    /// Run a mutating operation against `core_wallet` and arm the rewind
    /// barrier if it lowered `synced_height` in memory.
    ///
    /// Neither an account add nor `ChainTruncated` lowers the persister's
    /// cursor, so any in-memory lowering arms the barrier and owes the host
    /// the lowered cursor on the next DashPay backfill round.
    fn with_rewind_tracking<T>(&mut self, f: impl FnOnce(&mut ManagedWalletInfo) -> T) -> T {
        let before = self.core_wallet.metadata.synced_height;
        let result = f(&mut self.core_wallet);
        let after = self.core_wallet.metadata.synced_height;
        if after < before {
            self.rewind_barrier.arm();
            let epoch = self.rewind_barrier.epoch();
            self.dashpay_backfill.owe_cursor(after, epoch);
        }
        result
    }
}

// ---------------------------------------------------------------------------
// WalletInfoInterface — delegate to `self.core_wallet`
// ---------------------------------------------------------------------------

impl WalletInfoInterface for PlatformWalletInfo {
    fn from_wallet(wallet: &Wallet, birth_height: CoreBlockHeight) -> Self {
        Self::from_core(ManagedWalletInfo::from_wallet(wallet, birth_height))
    }

    fn from_wallet_with_name(wallet: &Wallet, name: String, birth_height: CoreBlockHeight) -> Self {
        Self::from_core(ManagedWalletInfo::from_wallet_with_name(
            wallet,
            name,
            birth_height,
        ))
    }

    delegate_core! {
        fn network(&self) -> Network;
        fn wallet_id(&self) -> [u8; 32];
        fn name(&self) -> Option<&str>;
        fn description(&self) -> Option<&str>;
        fn birth_height(&self) -> CoreBlockHeight;
        fn monitored_addresses(&self) -> Vec<DashAddress>;
        fn monitored_script_pubkeys(&self) -> Vec<ScriptBuf>;
        fn monitored_filter_elements(&self) -> Vec<Vec<u8>>;
        fn utxos(&self) -> BTreeSet<&Utxo>;
        fn get_spendable_utxos(&self) -> BTreeSet<&Utxo>;
        fn balance(&self) -> WalletCoreBalance;
        fn transaction_history(&self) -> Vec<&TransactionRecord>;
        fn accounts(&self) -> &ManagedAccountCollection;
        fn unrecorded_spend_heights(&self, tx: &Transaction) -> BTreeSet<u32>;
        fn immature_transactions(&self) -> Vec<Transaction>;
        fn last_processed_height(&self) -> CoreBlockHeight;
        fn synced_height(&self) -> CoreBlockHeight;
        fn matured_coinbase_records(
            &self,
            old_height: CoreBlockHeight,
            new_height: CoreBlockHeight
        ) -> Vec<TransactionRecord>;
        fn last_applied_chain_lock(&self) -> Option<&ChainLock>;
    }

    delegate_core! {
        mut
        fn set_name(&mut self, name: String);
        fn set_description(&mut self, description: Option<String>);
        fn update_last_synced(&mut self, timestamp: u64);
        fn update_balance(&mut self);
        fn accounts_mut(&mut self) -> &mut ManagedAccountCollection;
        fn update_last_processed_height(&mut self, current_height: u32);
        fn mark_instant_send_utxos(&mut self, txid: &Txid, lock: &InstantLock) -> bool;
        fn note_chain_lock_height(&mut self, height: CoreBlockHeight);
    }

    /// Forwarded plus platform-inserted receival accounts and any predecessor
    /// generation offset (`RewindBarrier::inherit`), so filter batches cannot
    /// certify coverage across account additions or same-id wallet replacement.
    fn account_generation(&self) -> u64 {
        self.core_wallet
            .account_generation()
            .wrapping_add(self.rewind_barrier.account_registrations())
            .wrapping_add(self.rewind_barrier.generation_base())
    }

    /// Count `SyncHeightAdvanced` emissions for [`RewindBarrier`](crate::changeset::core_bridge::RewindBarrier).
    fn update_synced_height(&mut self, current_height: u32) {
        self.rewind_barrier.note_emitted();
        self.core_wallet.update_synced_height(current_height);
    }

    fn truncate_above(&mut self, height: CoreBlockHeight) -> Result<Truncation, key_wallet::Error> {
        self.with_rewind_tracking(|core| core.truncate_above(height))
    }

    /// Preserve owned outpoints spent by records about to be dropped by the
    /// ChainLock (see [`PlatformWalletInfo::finalized_spends`]), then delegate.
    fn apply_chain_lock(&mut self, chain_lock: ChainLock) -> ApplyChainLockOutcome {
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
        let total_promoted: usize = outcome.locked_transactions.values().map(Vec::len).sum();
        tracing::debug!(
            cl_height,
            total_promoted,
            accounts_with_promotions = outcome.locked_transactions.len(),
            metadata_advanced = outcome.metadata_advanced,
            "apply_chain_lock delegated"
        );
        outcome
    }
}

/// Whether key-wallet drops a record once a ChainLock covers it.
const DROPS_FINALIZED_RECORDS: bool = cfg!(not(feature = "keep-finalized-transactions"));

/// Owned outpoints spent by `records` (excludes foreign inputs and
/// contact-owned watch-only accounts).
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

// ---------------------------------------------------------------------------
// WalletTransactionChecker — delegate to `self.core_wallet`
// ---------------------------------------------------------------------------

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
        let mut result = self
            .core_wallet
            .check_core_transaction(tx, context, wallet, update_state, update_balance)
            .await;
        if update_state {
            self.lock_arrived_tracked_collaterals(tx, &mut result);
        }
        // Keep owned spends of records dropped immediately on ChainLocked
        // arrival, gating on each record's own context (not this call's) so a
        // mempool spender attributed by a ChainLocked funding is not marked final.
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

// ---------------------------------------------------------------------------
// ManagedAccountOperations — delegate to `self.core_wallet` with rewind tracking
// ---------------------------------------------------------------------------

impl ManagedAccountOperations for PlatformWalletInfo {
    fn add_managed_account(
        &mut self,
        wallet: &Wallet,
        account_type: AccountType,
    ) -> key_wallet::Result<()> {
        self.with_rewind_tracking(|core| core.add_managed_account(wallet, account_type))
    }

    fn add_managed_account_from_xpub(
        &mut self,
        account_type: AccountType,
        account_xpub: ExtendedPubKey,
    ) -> key_wallet::Result<()> {
        self.with_rewind_tracking(|core| {
            core.add_managed_account_from_xpub(account_type, account_xpub)
        })
    }

    #[cfg(feature = "bls")]
    fn add_managed_bls_account(
        &mut self,
        wallet: &Wallet,
        account_type: AccountType,
    ) -> key_wallet::Result<()> {
        self.with_rewind_tracking(|core| core.add_managed_bls_account(wallet, account_type))
    }

    #[cfg(feature = "bls")]
    fn add_managed_bls_account_from_public_key(
        &mut self,
        account_type: AccountType,
        bls_public_key: [u8; 48],
    ) -> key_wallet::Result<()> {
        self.with_rewind_tracking(|core| {
            core.add_managed_bls_account_from_public_key(account_type, bls_public_key)
        })
    }

    #[cfg(feature = "eddsa")]
    fn add_managed_eddsa_account(
        &mut self,
        wallet: &Wallet,
        account_type: AccountType,
    ) -> key_wallet::Result<()> {
        self.with_rewind_tracking(|core| core.add_managed_eddsa_account(wallet, account_type))
    }

    #[cfg(feature = "eddsa")]
    fn add_managed_eddsa_account_from_public_key(
        &mut self,
        account_type: AccountType,
        ed25519_public_key: [u8; 32],
    ) -> key_wallet::Result<()> {
        self.with_rewind_tracking(|core| {
            core.add_managed_eddsa_account_from_public_key(account_type, ed25519_public_key)
        })
    }
}

// ---------------------------------------------------------------------------
// Debug
// ---------------------------------------------------------------------------

impl fmt::Debug for PlatformWalletInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlatformWalletInfo")
            .field("wallet_id", &hex::encode(self.core_wallet.wallet_id()))
            .field("identity_count", &self.identity_manager.identity_count())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use dashcore::{Block, BlockHash, OutPoint, TxIn, TxOut};
    use key_wallet::bip32::ChildIndex;
    use key_wallet::test_utils::TestWalletContext;
    use key_wallet::transaction_checking::BlockInfo;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet_manager::WalletInterface;

    use super::*;
    use crate::manager::accessors::txo_inventory_tests::{
        bip44_account_0, funding, in_block as inv_in_block, manager_with, query,
    };
    use crate::manager::accessors::{classify_outpoints, OutpointClass};

    fn spending(outpoint: OutPoint) -> Transaction {
        Transaction {
            version: 2,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: outpoint,
                ..Default::default()
            }],
            output: Vec::new(),
            special_transaction_payload: None,
        }
    }

    fn spend_of(previous_output: OutPoint) -> Transaction {
        let mut tx = spending(previous_output);
        tx.output.push(TxOut {
            value: 90_000,
            script_pubkey: DashAddress::dummy(Network::Testnet, 7).script_pubkey(),
        });
        tx
    }

    #[tokio::test]
    async fn should_keep_only_the_wallets_own_coins_a_finalized_spender_spent() {
        for first_seen_chain_locked in [false, true] {
            let mut ctx = TestWalletContext::new_random();
            let mut paid = spending(OutPoint {
                txid: Txid::from_slice(&[0x51; 32]).expect("valid txid"),
                vout: 0,
            });
            paid.output = vec![
                TxOut {
                    value: 6_000,
                    script_pubkey: ctx.receive_address.script_pubkey(),
                },
                TxOut {
                    value: 5_000,
                    script_pubkey: ScriptBuf::new_op_return(&[1]),
                },
            ];
            assert!(
                ctx.check_transaction(&paid, inv_in_block(100))
                    .await
                    .is_relevant
            );
            let ours = OutPoint::new(paid.txid(), 0);
            let theirs = OutPoint::new(paid.txid(), 1);
            let mut spend = spending(ours);
            spend.input.push(TxIn {
                previous_output: theirs,
                ..Default::default()
            });
            let (mut wm, wallet_id) = manager_with(ctx);
            let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).expect("wallet");

            if first_seen_chain_locked {
                let block = inv_in_block(101).block_info().copied().expect("mined");
                let context = TransactionContext::InChainLockedBlock(block);
                assert!(
                    info.check_core_transaction(&spend, context, wallet, true, true)
                        .await
                        .is_relevant
                );
            } else {
                assert!(
                    info.check_core_transaction(&spend, inv_in_block(101), wallet, true, true)
                        .await
                        .is_relevant
                );
                info.apply_chain_lock(ChainLock::dummy(101));
            }

            if DROPS_FINALIZED_RECORDS {
                assert_eq!(
                    info.finalized_spends,
                    HashSet::from([ours]),
                    "first seen ChainLocked: {first_seen_chain_locked}"
                );
            } else {
                assert!(info.finalized_spends.is_empty());
            }
        }
    }

    #[tokio::test]
    async fn should_not_finalize_a_mempool_spender_attributed_by_a_chain_locked_funding() {
        let ctx = TestWalletContext::new_random();
        let script = ctx.receive_address.script_pubkey();
        let funded = funding(script.clone(), 0x54, 6_000);
        let coin = OutPoint::new(funded.txid(), 0);
        let mut spender = spending(coin);
        spender.output = vec![TxOut {
            value: 5_000,
            script_pubkey: script.clone(),
        }];
        let (mut wm, wallet_id) = manager_with(ctx);
        {
            let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).expect("wallet");
            assert!(
                info.check_core_transaction(
                    &spender,
                    TransactionContext::Mempool,
                    wallet,
                    true,
                    true
                )
                .await
                .is_relevant
            );
            let block = inv_in_block(100).block_info().copied().expect("mined");
            let result = info
                .check_core_transaction(
                    &funded,
                    TransactionContext::InChainLockedBlock(block),
                    wallet,
                    true,
                    true,
                )
                .await;
            assert!(result.is_relevant);
            assert!(result
                .updated_records
                .iter()
                .any(|record| record.txid == spender.txid() && !record.context.is_chain_locked()));
            assert!(!info.finalized_spends.contains(&coin));
        }
        assert_eq!(
            classify_outpoints(&wm, &wallet_id, &[query(bip44_account_0(), coin, &script)]),
            vec![OutpointClass::Unknown]
        );
    }

    #[tokio::test]
    async fn should_name_each_coin_of_a_multi_account_spend_once() {
        let mut ctx = TestWalletContext::new_random();
        let bip32_xpub = ctx
            .wallet
            .accounts
            .standard_bip32_accounts
            .get(&ChildIndex::ZERO)
            .expect("BIP32 account")
            .account_xpub;
        let bip32_address = ctx
            .managed_wallet
            .first_bip32_managed_account_mut()
            .expect("BIP32 account")
            .next_receive_address(Some(&bip32_xpub))
            .expect("address");
        let to_bip44 = funding(ctx.receive_address.script_pubkey(), 0x52, 6_000);
        let to_bip32 = funding(bip32_address.script_pubkey(), 0x53, 7_000);
        assert!(
            ctx.check_transaction(&to_bip44, inv_in_block(100))
                .await
                .is_relevant
        );
        assert!(
            ctx.check_transaction(&to_bip32, inv_in_block(100))
                .await
                .is_relevant
        );
        let mut coins = vec![
            OutPoint::new(to_bip44.txid(), 0),
            OutPoint::new(to_bip32.txid(), 0),
        ];
        let mut spend = spending(coins[0]);
        spend.input.push(TxIn {
            previous_output: coins[1],
            ..Default::default()
        });
        let (mut wm, wallet_id) = manager_with(ctx);
        let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).expect("wallet");

        let result = info
            .check_core_transaction(&spend, inv_in_block(101), wallet, true, true)
            .await;
        assert_eq!(result.new_records.len(), 2, "one record per account");
        let mut named: Vec<OutPoint> =
            owned_spends(result.new_records.iter().chain(&result.updated_records)).collect();
        named.sort();
        coins.sort();
        assert_eq!(named, coins);
    }

    #[tokio::test]
    async fn should_prune_final_observed_spends_when_a_chain_lock_height_is_noted() {
        let mut wallet = Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::None)
            .expect("test wallet");
        let mut info = PlatformWalletInfo::from_wallet(&wallet, 0);
        let final_spend = OutPoint::new(Txid::from([0x01; 32]), 0);
        let open_spend = OutPoint::new(Txid::from([0x03; 32]), 0);
        for (outpoint, height) in [(final_spend, 50), (open_spend, 150)] {
            let block = BlockInfo::new(height, BlockHash::from([0x07; 32]), 1_735_689_600);
            info.check_core_transaction(
                &spending(outpoint),
                TransactionContext::InBlock(block),
                &mut wallet,
                true,
                false,
            )
            .await;
        }
        info.update_synced_height(100);
        assert_eq!(info.core_wallet.observed_spent_outpoints().len(), 2);

        info.note_chain_lock_height(200);

        let observed = info.core_wallet.observed_spent_outpoints();
        assert!(!observed.contains_key(&final_spend));
        assert!(observed.contains_key(&open_spend));
    }

    #[test]
    fn should_note_a_truncation_only_when_it_lowers_the_scan_cursor() {
        let wallet = Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::None)
            .expect("test wallet");
        let mut info = PlatformWalletInfo::from_wallet(&wallet, 0);
        info.core_wallet.metadata.last_processed_height = 1_000;
        info.core_wallet.update_synced_height(1_000);
        info.apply_chain_lock(ChainLock::dummy(950));

        assert!(info.truncate_above(949).is_err(), "below the chain lock");
        info.truncate_above(1_000).expect("a fork at the cursor");
        assert_eq!(info.synced_height(), 1_000);
        assert_eq!(info.rewind_barrier.epoch(), 0);
        assert_eq!(info.dashpay_backfill.unpersisted_cursor, None);

        info.truncate_above(960).expect("a fork below the cursor");
        assert_eq!(info.synced_height(), 960);
        assert_eq!(info.rewind_barrier.epoch(), 1);
        assert_eq!(info.dashpay_backfill.unpersisted_cursor, Some(960));
        assert_eq!(info.dashpay_backfill.unpersisted_cursor_epoch, Some(1));
    }

    #[tokio::test]
    async fn should_prune_observed_spends_up_to_a_noted_chain_lock_height() {
        let mut ctx = TestWalletContext::new_random();
        let below = OutPoint::new(Txid::from_byte_array([0x01; 32]), 0);
        let at = OutPoint::new(Txid::from_byte_array([0x02; 32]), 0);
        let above = OutPoint::new(Txid::from_byte_array([0x03; 32]), 0);
        ctx.check_transaction(&spend_of(below), inv_in_block(50))
            .await;
        ctx.check_transaction(&spend_of(at), inv_in_block(100))
            .await;
        ctx.check_transaction(&spend_of(above), inv_in_block(150))
            .await;
        ctx.managed_wallet.update_synced_height(200);
        let (mut manager, wallet_id) = manager_with(ctx);

        manager.note_chain_lock_height(100);

        let core = &manager
            .get_wallet_info(&wallet_id)
            .expect("wallet info")
            .core_wallet;
        let observed = core.observed_spent_outpoints();
        assert!(!observed.contains_key(&below));
        assert!(!observed.contains_key(&at));
        assert!(observed.contains_key(&above));
        assert!(core.last_applied_chain_lock().is_none());
    }

    #[tokio::test]
    async fn should_ask_to_reapply_the_block_of_a_spend_seen_before_its_funding() {
        let ctx = TestWalletContext::new_random();
        let funding = Transaction::dummy(&ctx.receive_address, 0..1, &[100_000]);
        let spend = spend_of(OutPoint::new(funding.txid(), 0));
        let (mut manager, wallet_id) = manager_with(ctx);
        let wallets = BTreeSet::from([wallet_id]);
        let spend_block = Block::dummy(200, vec![spend.clone()]);
        let funding_block = Block::dummy(100, vec![funding.clone()]);

        manager
            .process_block_for_wallets(&spend_block, spend_block.block_hash(), 200, &wallets)
            .await;
        let funded = manager
            .process_block_for_wallets(&funding_block, funding_block.block_hash(), 100, &wallets)
            .await;
        assert_eq!(
            funded.reapply_heights,
            BTreeMap::from([(wallet_id, BTreeSet::from([200]))])
        );

        manager
            .process_block_for_wallets(&spend_block, spend_block.block_hash(), 200, &wallets)
            .await;
        let info = manager.get_wallet_info(&wallet_id).expect("wallet info");
        assert!(info
            .transaction_history()
            .iter()
            .any(|record| record.txid == spend.txid()));
        assert!(info.unrecorded_spend_heights(&funding).is_empty());
    }
}
