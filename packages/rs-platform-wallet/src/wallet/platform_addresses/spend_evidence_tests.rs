//! A transfer and a withdrawal return what their wait established, beside what changed.

use crate::test_support::prelude::*;

use dash_sdk::platform::transition::broadcast::TypedWaitResult;
use dash_sdk::query_types::AddressInfos;
use key_wallet::PlatformP2PKHAddress;

use super::lock_order_tests::{account_balance, address_at, funds_at, manager, proof_of, register};
use crate::write_evidence::test_waits::{full_wait, EXECUTED_AT};
use crate::write_evidence::{split_typed_wait, WriteEvidence, WriteStep, Written};
use crate::PlatformAddressChangeSet;

/// What the wait of a spend returned when it left `address` holding 40 credits: every piece of
/// evidence a wait can carry, of the block [`EXECUTED_AT`].
fn spent_from(address: PlatformP2PKHAddress) -> TypedWaitResult<AddressInfos> {
    full_wait(proof_of(address, funds_at(40, 1, EXECUTED_AT)))
}

/// The spend recorded the balance its wait proved, at the block of that wait's proof, and the
/// evidence it returned is that wait, whole, under `step`.
async fn assert_settled(
    settled: Written<PlatformAddressChangeSet>,
    step: WriteStep,
    wallet: &PlatformWallet,
    address: PlatformP2PKHAddress,
) {
    assert_eq!(
        settled.evidence,
        WriteEvidence::waited(step, split_typed_wait(spent_from(address)).1)
    );
    let changed: Vec<_> = settled
        .value
        .addresses
        .iter()
        .map(|entry| (entry.address, entry.funds))
        .collect();
    assert_eq!(changed, [(address, funds_at(40, 1, EXECUTED_AT))]);
    assert_eq!(account_balance(wallet, &address).await, 40);
}

#[tokio::test]
async fn should_return_the_evidence_of_a_transfers_wait_and_record_its_balances() {
    let (manager, _store) = manager();
    let wallet = register(&manager).await;
    let address = address_at(&wallet, 0).await;

    let transferred = wallet.platform().settle_transfer(spent_from(address)).await;

    assert_settled(
        transferred,
        WriteStep::AddressFundsTransfer,
        &wallet,
        address,
    )
    .await;
}

#[tokio::test]
async fn should_return_the_evidence_of_a_withdrawals_wait_and_record_its_balances() {
    let (manager, _store) = manager();
    let wallet = register(&manager).await;
    let address = address_at(&wallet, 0).await;

    let withdrawn = wallet
        .platform()
        .settle_withdrawal(spent_from(address))
        .await;

    assert_settled(
        withdrawn,
        WriteStep::AddressCreditWithdrawal,
        &wallet,
        address,
    )
    .await;
}

/// A wallet that was removed while its spend waited stores nothing, and the spend, which
/// executed, still returns the evidence of its wait.
#[tokio::test]
async fn should_return_the_evidence_of_a_spend_whose_wallet_was_removed_meanwhile() {
    let (manager, store) = manager();
    let wallet = register(&manager).await;
    let address = address_at(&wallet, 0).await;
    manager.remove_wallet(&wallet.wallet_id()).await.unwrap();
    let writes = store.address_writes();

    let transferred = wallet.platform().settle_transfer(spent_from(address)).await;

    assert_eq!(
        transferred.evidence,
        WriteEvidence::waited(
            WriteStep::AddressFundsTransfer,
            split_typed_wait(spent_from(address)).1
        )
    );
    assert_eq!(transferred.value, PlatformAddressChangeSet::default());
    assert_eq!(store.address_writes(), writes);
}
