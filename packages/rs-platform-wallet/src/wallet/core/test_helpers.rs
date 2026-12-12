//! Shared compact test fixtures for `wallet::core` and `signed_payment_registry`.

use std::sync::Arc;

use dashcore::{Address as DashAddress, Network, OutPoint, Transaction, TxIn, Txid};
use key_wallet::account::account_type::StandardAccountType;
use key_wallet::account::AccountType;
use key_wallet::wallet::managed_wallet_info::transaction_builder::TransactionBuilder;
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet_manager::WalletManager;
use tokio::sync::RwLock;

use super::{core_transaction_builder, CoreWallet, SignedCoreTransaction, WalletGeneration};
use crate::broadcaster::TransactionBroadcaster;
use crate::test_support::doubles::{mock_testnet_sdk, ScriptedBroadcaster};
use crate::test_support::{
    funded_coinjoin_wallet_manager, funded_wallet_manager, funded_wallet_manager_dual_standard,
    funded_wallet_manager_with_contact, funded_wallet_manager_with_outputs, WalletSigner,
};
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::PlatformWalletError;

pub(crate) const DEFAULT_PAYMENT_AMOUNT: u64 = 1_000_000;

pub(crate) fn mock_sdk() -> Arc<dash_sdk::Sdk> {
    Arc::new(mock_testnet_sdk())
}

pub(crate) fn core_wallet<B: TransactionBroadcaster>(
    manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    broadcaster: Arc<B>,
    generation: Arc<WalletGeneration>,
) -> CoreWallet<B> {
    CoreWallet::new(mock_sdk(), manager, wallet_id, broadcaster, generation)
}

pub(crate) async fn funded_core<B: TransactionBroadcaster>(
    account_type: StandardAccountType,
    broadcaster: Arc<B>,
) -> (CoreWallet<B>, WalletSigner) {
    let (manager, wallet_id, generation, signer) = funded_wallet_manager(account_type).await;
    (
        core_wallet(manager, wallet_id, broadcaster, generation),
        signer,
    )
}

pub(crate) async fn accepting_core(
    account_type: StandardAccountType,
) -> (CoreWallet<ScriptedBroadcaster>, WalletSigner) {
    funded_core(account_type, Arc::new(ScriptedBroadcaster::accepting())).await
}

pub(crate) async fn accepting_core_with_outputs(
    outputs: &[u64],
) -> (CoreWallet<ScriptedBroadcaster>, WalletSigner) {
    let (manager, wallet_id, generation, signer) =
        funded_wallet_manager_with_outputs(StandardAccountType::BIP44Account, outputs).await;
    (
        core_wallet(
            manager,
            wallet_id,
            Arc::new(ScriptedBroadcaster::accepting()),
            generation,
        ),
        signer,
    )
}

pub(crate) async fn funded_dual_core(
    bip44_outputs: &[u64],
    bip32_outputs: &[u64],
) -> (CoreWallet<ScriptedBroadcaster>, WalletSigner) {
    let (manager, wallet_id, generation, signer) =
        funded_wallet_manager_dual_standard(bip44_outputs, bip32_outputs).await;
    (
        core_wallet(
            manager,
            wallet_id,
            Arc::new(ScriptedBroadcaster::accepting()),
            generation,
        ),
        signer,
    )
}

pub(crate) async fn funded_contact_core(
    bip44_outputs: &[u64],
    contact_outputs: &[u64],
) -> (CoreWallet<ScriptedBroadcaster>, WalletSigner, AccountType) {
    let (manager, wallet_id, generation, signer, contact) =
        funded_wallet_manager_with_contact(bip44_outputs, contact_outputs).await;
    (
        core_wallet(
            manager,
            wallet_id,
            Arc::new(ScriptedBroadcaster::accepting()),
            generation,
        ),
        signer,
        contact,
    )
}

pub(crate) async fn funded_coinjoin_core() -> (CoreWallet<ScriptedBroadcaster>, WalletSigner) {
    let (manager, wallet_id, generation, signer) = funded_coinjoin_wallet_manager().await;
    (
        core_wallet(
            manager,
            wallet_id,
            Arc::new(ScriptedBroadcaster::accepting()),
            generation,
        ),
        signer,
    )
}

pub(crate) fn standard_preference(account_type: StandardAccountType) -> AccountTypePreference {
    match account_type {
        StandardAccountType::BIP44Account => AccountTypePreference::BIP44,
        StandardAccountType::BIP32Account => AccountTypePreference::BIP32,
    }
}

pub(crate) fn preference_standard(preference: AccountTypePreference) -> StandardAccountType {
    match preference {
        AccountTypePreference::BIP44 => StandardAccountType::BIP44Account,
        AccountTypePreference::BIP32 => StandardAccountType::BIP32Account,
        other => unreachable!("non-standard account preference in test: {other:?}"),
    }
}

pub(crate) fn payment_builder(tag: u8, amount: u64) -> TransactionBuilder {
    core_transaction_builder().add_output(
        &DashAddress::dummy(Network::Testnet, usize::from(tag)),
        amount,
    )
}

pub(crate) async fn try_finalize<B: TransactionBroadcaster>(
    core: &CoreWallet<B>,
    account_type: AccountTypePreference,
    signer: &WalletSigner,
) -> Result<SignedCoreTransaction, PlatformWalletError> {
    core.finalize_transaction(
        payment_builder(42, DEFAULT_PAYMENT_AMOUNT),
        &[account_type],
        0,
        signer,
    )
    .await
}

pub(crate) async fn finalize<B: TransactionBroadcaster>(
    core: &CoreWallet<B>,
    account_type: AccountTypePreference,
    signer: &WalletSigner,
) -> SignedCoreTransaction {
    try_finalize(core, account_type, signer)
        .await
        .expect("finalize should succeed")
}

pub(crate) async fn advance_processed_height<B: TransactionBroadcaster>(
    core: &CoreWallet<B>,
    height: u32,
) {
    let mut wm = core.wallet_manager.write().await;
    let (_, info) = wm
        .get_wallet_and_info_mut(&core.wallet_id())
        .expect("wallet present in manager");
    info.core_wallet.update_last_processed_height(height);
}

pub(crate) fn dummy_outpoint(byte: u8, vout: u32) -> OutPoint {
    OutPoint::new(Txid::from([byte; 32]), vout)
}

pub(crate) fn spending_tx(outpoints: &[OutPoint]) -> Transaction {
    Transaction {
        version: 2,
        lock_time: 0,
        input: outpoints
            .iter()
            .map(|&previous_output| TxIn {
                previous_output,
                ..Default::default()
            })
            .collect(),
        output: Vec::new(),
        special_transaction_payload: None,
    }
}
