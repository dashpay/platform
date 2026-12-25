use std::sync::Arc;

use key_wallet::account::account_type::StandardAccountType;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

use super::{Refusal, WalletLedger};
use crate::error::PlatformWalletError;
use crate::test_support::funded_wallet_manager;
use crate::wallet::core::WalletGeneration;

async fn registered_ledger() -> WalletLedger {
    let (registry, wallet_id, generation, _signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    WalletLedger::new(registry, wallet_id, generation)
}

async fn replace_registration(ledger: &WalletLedger) -> WalletLedger {
    let replacement = Arc::new(WalletGeneration::new());
    ledger
        .registry()
        .write()
        .await
        .get_wallet_info_mut(&ledger.wallet_id())
        .expect("the wallet is registered")
        .generation = Arc::clone(&replacement);
    WalletLedger::new(
        Arc::clone(ledger.registry()),
        ledger.wallet_id(),
        replacement,
    )
}

fn refused<T: std::fmt::Debug>(access: Result<T, PlatformWalletError>, ledger: &WalletLedger) {
    match access {
        Err(PlatformWalletError::WalletNotFound(id)) => {
            assert_eq!(id, hex::encode(ledger.wallet_id()))
        }
        other => panic!("expected the wallet to be refused as not found, got {other:?}"),
    }
}

#[tokio::test]
async fn should_read_and_change_the_state_of_its_own_registration() {
    let ledger = registered_ledger().await;

    {
        let mut state = ledger.write().await.expect("the registration is current");
        let (wallet, info) = state.wallet_and_info_mut();
        assert_eq!(wallet.wallet_id, ledger.wallet_id());
        info.core_wallet.update_last_processed_height(77);
    }

    let state = ledger.read().await.expect("the registration is current");
    assert_eq!(state.core_wallet.last_processed_height(), 77);
    assert_eq!(state.wallet().wallet_id, ledger.wallet_id());
    assert!(ledger.owns(&state));
    drop(state);
    assert!(ledger.is_current().await);
}

#[tokio::test]
async fn should_refuse_every_access_once_the_wallet_is_registered_again_under_its_id() {
    let stale = registered_ledger().await;
    let current = replace_registration(&stale).await;

    refused(stale.read().await, &stale);
    refused(stale.write().await, &stale);
    refused(stale.try_read().expect("the lock is free"), &stale);
    refused(stale.try_write().expect("the lock is free"), &stale);
    assert!(!stale.is_current().await);

    assert!(current.read().await.is_ok());
    assert!(current.write().await.is_ok());
    assert!(current.is_current().await);
    assert!(current.shares_registry_with(&stale));
}

#[tokio::test]
async fn should_refuse_every_access_once_the_wallet_is_removed() {
    let ledger = registered_ledger().await;
    ledger
        .registry()
        .write()
        .await
        .remove_wallet(&ledger.wallet_id())
        .expect("the wallet is registered");

    refused(ledger.read().await, &ledger);
    refused(ledger.write().await, &ledger);
    assert!(!ledger.is_current().await);
}

#[tokio::test]
async fn should_tell_a_removed_wallet_from_a_replaced_one() {
    let stale = registered_ledger().await;
    replace_registration(&stale).await;
    assert_eq!(
        stale.read_or_refusal().await.unwrap_err(),
        Refusal::Replaced
    );
    assert_eq!(
        stale.write_or_refusal().await.unwrap_err(),
        Refusal::Replaced
    );

    stale
        .registry()
        .write()
        .await
        .remove_wallet(&stale.wallet_id())
        .expect("the wallet is registered");
    assert_eq!(stale.read_or_refusal().await.unwrap_err(), Refusal::Removed);
    assert_eq!(
        stale.write_or_refusal().await.unwrap_err(),
        Refusal::Removed
    );
}

#[tokio::test]
async fn should_refuse_a_stale_handle_outside_the_runtime_too() {
    let stale = registered_ledger().await;
    let current = replace_registration(&stale).await;

    tokio::task::spawn_blocking(move || {
        refused(stale.blocking_read(), &stale);
        refused(stale.blocking_write(), &stale);
        assert!(current.blocking_read().is_ok());
        assert!(current.blocking_write().is_ok());
    })
    .await
    .expect("the blocking accesses do not panic");
}

#[tokio::test]
async fn should_not_wait_for_the_lock_when_asked_not_to() {
    let ledger = registered_ledger().await;

    let reading = ledger.read().await.expect("the registration is current");
    assert!(ledger.try_read().is_some_and(|state| state.is_ok()));
    assert!(ledger.try_write().is_none());
    drop(reading);

    let writing = ledger.write().await.expect("the registration is current");
    assert!(ledger.try_read().is_none());
    assert!(ledger.try_write().is_none());
    drop(writing);

    assert!(ledger.try_write().is_some_and(|state| state.is_ok()));
}

#[tokio::test]
async fn should_keep_the_registration_proved_while_a_guard_is_held() {
    let ledger = Arc::new(registered_ledger().await);
    let state = ledger.read().await.expect("the registration is current");

    let removal = tokio::spawn({
        let ledger = Arc::clone(&ledger);
        async move {
            ledger
                .registry()
                .write()
                .await
                .remove_wallet(&ledger.wallet_id())
                .expect("the wallet is registered");
        }
    });
    tokio::task::yield_now().await;
    assert!(!removal.is_finished());
    assert_eq!(state.wallet().wallet_id, ledger.wallet_id());
    drop(state);

    removal
        .await
        .expect("the removal runs once the guard is gone");
    refused(ledger.read().await, &ledger);
}

#[tokio::test]
async fn should_downgrade_a_write_without_letting_a_writer_in() {
    let ledger = registered_ledger().await;
    let mut writing = ledger.write().await.expect("the registration is current");
    writing.core_wallet.update_last_processed_height(12);

    let reading = writing.downgrade();
    assert!(ledger.try_write().is_none());
    assert!(ledger.try_read().is_some_and(|state| state.is_ok()));
    assert_eq!(reading.core_wallet.last_processed_height(), 12);
}

#[tokio::test]
async fn should_take_whatever_is_under_its_id_when_not_bound_to_a_registration() {
    let bound = registered_ledger().await;
    let unbound = WalletLedger::unbound(Arc::clone(bound.registry()), bound.wallet_id());
    replace_registration(&bound).await;

    assert!(unbound.read().await.is_ok());
    assert!(unbound.write().await.is_ok());
    refused(bound.read().await, &bound);
}
