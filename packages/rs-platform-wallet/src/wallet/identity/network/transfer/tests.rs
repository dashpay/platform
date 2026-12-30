use super::*;
use crate::test_support::prelude::*;
use crate::test_support::signing::wallet_with_signing_keys;
use crate::write_evidence::test_waits::full_wait;

/// What the transfer's wait established reaches the caller whole, and the sender's proved
/// balance is stored as before.
#[tokio::test]
async fn should_return_the_evidence_of_a_credit_transfers_wait_and_store_the_senders_balance() {
    let wallet = wallet_with_signing_keys().await;
    let sender = Identifier::default();

    let written = wallet
        .identity()
        .settle_credit_transfer(&sender, full_wait((5_000, 9_000)))
        .await
        .expect("the transfer is settled");

    assert_eq!(
        written.evidence,
        WriteEvidence::waited(WriteStep::IdentityCreditTransfer, full_wait(()))
    );
    assert_eq!(wallet.managed_balance(&sender).await, 5_000);
}
