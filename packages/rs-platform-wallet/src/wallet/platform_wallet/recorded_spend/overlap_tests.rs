//! Two calls for one request, the second beginning before the first has recorded anything: the
//! request is paid once.

use std::pin::pin;
use std::time::Duration;

use dpp::state_transition::identity_credit_transfer_transition::accessors::IdentityCreditTransferTransitionAccessorsV0;
use dpp::state_transition::identity_credit_withdrawal_transition::accessors::IdentityCreditWithdrawalTransitionAccessorsV0;
use tokio::time::timeout;

use super::*;
use crate::error::PaymentDelivery;
use crate::outbox::kind::AddressFundsTransfer;
use crate::test_support::outbox::{still_possible, ScriptedReads};
use crate::test_support::overlap::{assert_waits, Pause};
use crate::test_support::prelude::*;
use crate::wallet::identity::network::{signed_credit_transfer, signed_withdrawal};
use crate::wallet::platform_addresses::AddressSpend;
use crate::wallet::platform_wallet::address_spend::fixture::{Fixture, ACCOUNT};
use crate::wallet::platform_wallet::identity_credit_spend::fixture::{
    Fixture as IdentityFixture, NONCE_ON_PLATFORM,
};

fn timed_out() -> dash_sdk::Error {
    dash_sdk::Error::Generic("the wait timed out".to_string())
}

fn unanswered() -> SpendAnswer {
    SpendAnswer::Waited(Err(timed_out()))
}

/// The second call waits until the first is recorded, and no longer: it is refused by the first
/// one's record while that is signed and not sent yet.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_transfer_that_began_before_the_first_was_recorded() {
    let fixture = Fixture::new().await;
    let reads = ScriptedReads::answering(still_possible());
    let (before_record, before_send) = (Pause::default(), Pause::default());
    let mut first = pin!(fixture.transfer_paused(
        &reads,
        unanswered(),
        async || {
            before_record.hold().await;
            Ok(())
        },
        async || before_send.hold().await,
    ));
    let mut second = pin!(fixture.transfer());

    before_record.reached_by(first.as_mut()).await;
    assert_waits(second.as_mut()).await;
    before_record.release();
    before_send.reached_by(first.as_mut()).await;
    let earlier = fixture.wallet.pending_operation();
    let refusal = second.await.unwrap_err();

    assert_matches!(
        &refusal,
        PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == earlier.id.to_string()
    );
    assert_eq!(refusal.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(earlier.state, OperationState::Recorded);

    before_send.release();
    first.await.unwrap_err();
    assert_eq!(fixture.signer.asked(), 1);
    assert_eq!(fixture.wallet.pending_operation().id, earlier.id);
}

/// However late the second call gets to look: the first has executed and is closed by then, so no
/// open operation is left to refuse it. It is told that the first executed, once.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_transfer_that_began_before_the_first_was_recorded_and_closed() {
    let mut fixture = Fixture::new().await;
    fixture.expect_addresses_after().await;
    let reads = ScriptedReads::in_block(0, 0);
    let before_record = Pause::default();
    let mut recorded = None;
    let mut first = Box::pin(fixture.transfer_paused(
        &reads,
        unanswered(),
        async || {
            before_record.hold().await;
            Ok(())
        },
        async || recorded = Some(fixture.wallet.pending_operation().id),
    ));
    let mut second = pin!(fixture.transfer_with(&reads, Ok(fixture.waited(0))));

    before_record.reached_by(first.as_mut()).await;
    assert_waits(second.as_mut()).await;
    before_record.release();
    first.await.expect("executed");
    assert!(fixture.wallet.open_operations().is_empty());
    let refusal = second.await.unwrap_err();

    let recorded = recorded.expect("recorded").to_string();
    assert_matches!(
        &refusal,
        PlatformWalletError::EarlierOperationExecuted { operation } if *operation == recorded
    );
    assert_eq!(refusal.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(fixture.signer.asked(), 1);

    fixture
        .transfer_with(&reads, Ok(fixture.waited(0)))
        .await
        .expect("a new transfer");
    assert_eq!(fixture.signer.asked(), 2);
}

/// A first call that fails before its record, or that the host cancels there, paid nothing and
/// leaves nothing: the one that waited goes ahead.
#[tokio::test(flavor = "multi_thread")]
async fn should_let_a_waiting_transfer_go_when_the_first_ends_before_its_record() {
    for cancelled in [false, true] {
        let fixture = Fixture::new().await;
        let reads = ScriptedReads::answering(still_possible());
        let before_record = Pause::default();
        let mut first = Box::pin(fixture.transfer_paused(
            &reads,
            unanswered(),
            async || {
                before_record.hold().await;
                Err(PlatformWalletError::AddressOperation("no nonces".into()))
            },
            async || unreachable!("nothing was signed"),
        ));
        let mut second = pin!(fixture.transfer());

        before_record.reached_by(first.as_mut()).await;
        assert_waits(second.as_mut()).await;
        if cancelled {
            drop(first);
        } else {
            before_record.release();
            let failed = first.await.unwrap_err();
            assert!(failed.to_string().contains("no nonces"), "{failed}");
        }
        assert!(fixture.wallet.open_operations().is_empty());
        let sent = second.await.unwrap_err();

        assert_eq!(sent.payment_delivery(), PaymentDelivery::MaybeSent);
        assert_eq!(fixture.signer.asked(), 1, "cancelled: {cancelled}");
        assert_eq!(fixture.wallet.open_operations().len(), 1);
    }
}

/// Two calls overlap beside an earlier transfer that turns out to have executed. The first closes
/// its record; the second does not find it open any more, and is refused all the same.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_each_overlapping_transfer_when_an_earlier_one_executed() {
    let mut fixture = Fixture::new().await;
    fixture.transfer().await.unwrap_err();
    let earlier = fixture.wallet.pending_operation().id.to_string();
    fixture.expect_addresses_after().await;
    let executed = ScriptedReads::in_block(0, 0);
    let intent = AddressSpend::Transfer(AddressFundsTransfer {
        account_index: ACCOUNT,
    })
    .intent_key();
    let held = fixture
        .wallet
        .outbox()
        .admit(fixture.wallet.wallet_id(), intent)
        .await
        .expect("admitted");
    let mut calls = [(); 2].map(|()| Box::pin(fixture.transfer_with(&executed, Err(timed_out()))));
    for call in &mut calls {
        assert_waits(call.as_mut()).await;
    }
    drop(held);

    for call in calls {
        assert_matches!(
            call.await.unwrap_err(),
            PlatformWalletError::EarlierOperationExecuted { operation } if operation == earlier
        );
    }
    assert_eq!(fixture.signer.asked(), 1, "the earlier transfer alone");
}

/// Removing a wallet does not wait for a transfer that is still being prepared, over a slow node
/// for one. Neither that transfer nor the one behind it is sent.
#[tokio::test(flavor = "multi_thread")]
async fn should_remove_a_wallet_beside_a_transfer_that_is_not_recorded_yet() {
    let fixture = Fixture::new().await;
    let reads = ScriptedReads::answering(still_possible());
    let before_record = Pause::default();
    let mut first = pin!(fixture.transfer_paused(
        &reads,
        unanswered(),
        async || {
            before_record.hold().await;
            Ok(())
        },
        async || unreachable!("nothing was signed"),
    ));
    let mut second = pin!(fixture.transfer());
    before_record.reached_by(first.as_mut()).await;
    assert_waits(second.as_mut()).await;

    timeout(
        Duration::from_secs(30),
        fixture.manager.remove_wallet(&fixture.wallet.wallet_id()),
    )
    .await
    .expect("not held up by the transfers")
    .expect("removed");
    before_record.release();

    for refusal in [first.await.unwrap_err(), second.await.unwrap_err()] {
        assert_matches!(refusal, PlatformWalletError::WalletRemovedBeforeSend(_));
    }
    assert_eq!(fixture.signer.asked(), 0);
    assert!(fixture.wallet.open_operations().is_empty());
}

/// The withdrawal goes through the same step. A transfer of the same account is another request,
/// and does not wait: from another address, it goes out meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_an_address_withdrawal_that_began_before_the_first_was_recorded() {
    let fixture = Fixture::new().await;
    let reads = ScriptedReads::answering(still_possible());
    let before_record = Pause::default();
    let mut first = pin!(fixture.withdraw_paused(
        &reads,
        unanswered(),
        async || {
            before_record.hold().await;
            Ok(())
        },
        async || (),
    ));
    let mut second = pin!(fixture.withdraw());

    before_record.reached_by(first.as_mut()).await;
    assert_waits(second.as_mut()).await;
    fixture
        .transfer_of(ACCOUNT, fixture.second_input())
        .await
        .unwrap_err();
    let transfer = fixture.wallet.pending_operation().id;
    before_record.release();
    first.await.unwrap_err();
    let refusal = second.await.unwrap_err();

    let open = fixture.wallet.open_operations();
    assert_eq!(open.len(), 2);
    let withdrawal = open
        .iter()
        .find(|record| record.id != transfer)
        .expect("the first withdrawal");
    assert_matches!(
        &refusal,
        PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == withdrawal.id.to_string()
    );
    assert_eq!(refusal.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(fixture.signer.asked(), 2, "one transfer, one withdrawal");
}

/// The credit transfer goes through the same step. A withdrawal of the same identity is another
/// request, and does not wait: each is signed over a nonce of its own.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_credit_transfer_that_began_before_the_first_was_recorded() {
    let fixture = IdentityFixture::new().await;
    let reads = ScriptedReads::answering(still_possible());
    let before_record = Pause::default();
    let mut first = pin!(fixture.transfer_paused(&reads, unanswered(), async || {
        before_record.hold().await;
        Ok(())
    }));
    let mut second = pin!(fixture.transfer());

    before_record.reached_by(first.as_mut()).await;
    assert_waits(second.as_mut()).await;
    fixture.withdraw().await.unwrap_err();
    let withdrawal = fixture.wallet.pending_operation();
    before_record.release();
    first.await.unwrap_err();
    let refusal = second.await.unwrap_err();

    let open = fixture.wallet.open_operations();
    assert_eq!(open.len(), 2);
    let transfer = open
        .iter()
        .find(|record| record.id != withdrawal.id)
        .expect("the first transfer");
    assert_matches!(
        &refusal,
        PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == transfer.id.to_string()
    );
    assert_eq!(refusal.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(
        signed_withdrawal(&withdrawal).expect("signed").nonce(),
        NONCE_ON_PLATFORM + 1
    );
    assert_eq!(
        signed_credit_transfer(transfer).expect("signed").nonce(),
        NONCE_ON_PLATFORM + 2
    );
}
