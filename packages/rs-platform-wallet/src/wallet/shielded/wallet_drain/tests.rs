use super::*;
use crate::test_support::prelude::*;
use crate::{
    broadcaster::SpvBroadcaster,
    events::PlatformEventManager,
    spv::SpvRuntime,
    test_support::{funded_wallet_manager_with_contact, funded_wallet_manager_with_outputs},
};
use tokio::sync::Notify;

async fn wallet_with_outputs(outputs: &[u64]) -> PlatformWallet {
    wallet_with_outputs_on(outputs, fixtures::mock_sdk()).await
}

async fn wallet_with_outputs_on(outputs: &[u64], sdk: Arc<dash_sdk::Sdk>) -> PlatformWallet {
    let (manager, id, generation, _) =
        funded_wallet_manager_with_outputs(StandardAccountType::BIP44Account, outputs).await;
    let spv = Arc::new(SpvRuntime::new(
        manager.clone(),
        Arc::new(PlatformEventManager::new(Vec::new())),
    ));
    PlatformWallet::new(
        sdk,
        id,
        manager,
        generation,
        Arc::new(Notify::new()),
        Arc::new(crate::changeset::CommitQueue::new(Arc::new(
            NoPlatformPersistence,
        ))),
        Arc::new(SpvBroadcaster::new(spv)),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        crate::changeset::DurableCursors::default(),
    )
}

#[tokio::test]
async fn should_wallet_drain_preview_report_fees_and_leave_wallet_unchanged() {
    let wallet = wallet_with_outputs(&[100_000, 200_000]).await;
    let before = {
        let manager = wallet.wallet_manager().read().await;
        format!("{:?}", manager.info(&wallet.wallet_id()).core_wallet)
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
        let manager = wallet.wallet_manager().read().await;
        format!("{:?}", manager.info(&wallet.wallet_id()).core_wallet)
    };
    assert_eq!(before, after);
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
        let mut manager = wallet.wallet_manager().write().await;
        let info = manager.info_mut(&wallet.wallet_id());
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
        fixtures::mock_sdk(),
        id,
        manager.clone(),
        generation,
        Arc::new(Notify::new()),
        Arc::new(crate::changeset::CommitQueue::new(Arc::new(
            NoPlatformPersistence,
        ))),
        Arc::new(SpvBroadcaster::new(spv)),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        crate::changeset::DurableCursors::default(),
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
        let info = manager.info_mut(&id);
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
        let info = manager.info_mut(&id);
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

#[tokio::test]
async fn should_quote_a_drain_at_the_network_s_version_before_any_other_proved_read() {
    let latest = PlatformVersion::latest().protocol_version;
    let outputs = [100_000_000];
    let behind = fixtures::sdk_behind_its_network(14, latest).await;

    let quote = wallet_with_outputs_on(&outputs, Arc::new(behind))
        .await
        .shielded_wallet_drain_preview(0, 0)
        .await
        .unwrap();

    let at_latest = wallet_with_outputs_on(&outputs, Arc::new(fixtures::latest_sdk()))
        .await
        .shielded_wallet_drain_preview(0, 0)
        .await
        .unwrap();
    assert_eq!(quote, at_latest);
}
