use super::*;
use crate::broadcaster::SpvBroadcaster;
use crate::events::PlatformEventManager;
use crate::spv::SpvRuntime;
use crate::test_support::{funded_wallet_manager_with_contact, funded_wallet_manager_with_outputs};
use crate::wallet::persister::NoPlatformPersistence;
use key_wallet::account::StandardAccountType;
use key_wallet::bip32::ChildIndex;
use std::sync::Arc;
use tokio::sync::Notify;

async fn wallet_with_outputs(outputs: &[u64]) -> PlatformWallet {
    let (manager, id, generation, _) =
        funded_wallet_manager_with_outputs(StandardAccountType::BIP44Account, outputs).await;
    let spv = Arc::new(SpvRuntime::new(
        manager.clone(),
        Arc::new(PlatformEventManager::new(Vec::new())),
    ));
    PlatformWallet::new(
        Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap()),
        id,
        manager,
        generation,
        Arc::new(Notify::new()),
        Arc::new(NoPlatformPersistence),
        Arc::new(SpvBroadcaster::new(spv)),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        crate::changeset::DurableCursors::default(),
        Default::default(),
    )
}

#[tokio::test]
async fn should_wallet_drain_preview_report_fees_and_leave_wallet_unchanged() {
    let wallet = wallet_with_outputs(&[100_000, 200_000]).await;
    let before = {
        let manager = wallet.wallet_manager.read().await;
        format!(
            "{:?}",
            manager
                .get_wallet_info(&wallet.wallet_id())
                .unwrap()
                .core_wallet
        )
    };
    let quote = wallet.shielded_wallet_drain_preview(0, 0).await.unwrap();
    assert_eq!(quote.status, WalletDrainPreviewStatus::Ready);
    assert_eq!(quote.candidate_balance_duffs, 300_000);
    assert_eq!(quote.candidate_input_count, 2);
    assert_eq!(
        quote.estimated_lock_duffs,
        Some(300_000 - quote.estimated_l1_fee_duffs.unwrap())
    );
    assert_eq!(
        quote.estimated_recipient_credits,
        Some(
            (300_000 - quote.estimated_l1_fee_duffs.unwrap()) * CREDITS_PER_DUFF
                - quote.pool_fee_credits
        )
    );
    assert_eq!(
        wallet.shielded_wallet_drain_preview(0, 0).await.unwrap(),
        quote
    );
    let after = {
        let manager = wallet.wallet_manager.read().await;
        format!(
            "{:?}",
            manager
                .get_wallet_info(&wallet.wallet_id())
                .unwrap()
                .core_wallet
        )
    };
    assert_eq!(
        before, after,
        "preview must not consume addresses, reserve coins or mutate state"
    );
}

#[tokio::test]
async fn should_wallet_drain_preview_distinguish_limit_and_insufficient_funds() {
    let tiny = wallet_with_outputs(&[1]).await;
    assert_eq!(
        tiny.shielded_wallet_drain_preview(0, 0)
            .await
            .unwrap()
            .status,
        WalletDrainPreviewStatus::InsufficientFunds
    );
    let large = wallet_with_outputs(&vec![10_000; 101]).await;
    let quote = large.shielded_wallet_drain_preview(0, 0).await.unwrap();
    assert_eq!(
        quote.status,
        WalletDrainPreviewStatus::InputLimitMayBeExceeded
    );
    assert_eq!(quote.candidate_input_count, 101);
    assert_eq!(quote.estimated_l1_fee_duffs, None);
    assert_eq!(quote.estimated_recipient_credits, None);
    assert_eq!(quote.estimated_lock_duffs, None);
}

#[tokio::test]
async fn should_wallet_drain_preview_exclude_nonfinal_and_locked_inputs() {
    let wallet = wallet_with_outputs(&[100_000, 200_000, 300_000]).await;
    {
        let mut manager = wallet.wallet_manager.write().await;
        let info = manager.get_wallet_info_mut(&wallet.wallet_id()).unwrap();
        let account = info
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap();
        for utxo in account.utxos.values_mut() {
            if utxo.value() == 200_000 {
                utxo.is_confirmed = false;
                utxo.is_instantlocked = false;
            }
            if utxo.value() == 300_000 {
                utxo.is_locked = true;
            }
        }
    }
    let quote = wallet.shielded_wallet_drain_preview(0, 0).await.unwrap();
    assert_eq!(quote.candidate_input_count, 1);
    assert_eq!(quote.candidate_balance_duffs, 100_000);
}

#[tokio::test]
async fn should_wallet_drain_preview_include_dashpay_and_newly_final_funds() {
    let (manager, id, generation, _, _) =
        funded_wallet_manager_with_contact(&[100_000], &[200_000]).await;
    let spv = Arc::new(SpvRuntime::new(
        manager.clone(),
        Arc::new(PlatformEventManager::new(Vec::new())),
    ));
    let wallet = PlatformWallet::new(
        Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap()),
        id,
        manager.clone(),
        generation,
        Arc::new(Notify::new()),
        Arc::new(NoPlatformPersistence),
        Arc::new(SpvBroadcaster::new(spv)),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        crate::changeset::DurableCursors::default(),
        Default::default(),
    );
    assert_eq!(
        wallet
            .shielded_wallet_drain_preview(0, 0)
            .await
            .unwrap()
            .candidate_balance_duffs,
        300_000
    );
    {
        let mut manager = manager.write().await;
        let info = manager.get_wallet_info_mut(&id).unwrap();
        for account in info
            .core_wallet
            .accounts
            .dashpay_receival_accounts
            .values_mut()
        {
            for utxo in account.utxos.values_mut() {
                utxo.is_confirmed = false;
                utxo.is_instantlocked = false;
            }
        }
    }
    assert_eq!(
        wallet
            .shielded_wallet_drain_preview(0, 0)
            .await
            .unwrap()
            .candidate_balance_duffs,
        100_000
    );
    {
        let mut manager = manager.write().await;
        let info = manager.get_wallet_info_mut(&id).unwrap();
        for account in info
            .core_wallet
            .accounts
            .dashpay_receival_accounts
            .values_mut()
        {
            for utxo in account.utxos.values_mut() {
                utxo.is_instantlocked = true;
            }
        }
    }
    assert_eq!(
        wallet
            .shielded_wallet_drain_preview(0, 0)
            .await
            .unwrap()
            .candidate_balance_duffs,
        300_000
    );
}
