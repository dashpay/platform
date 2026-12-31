//! Two calls for one request, the second beginning before the first has recorded anything: the
//! request is paid once.

use std::fmt::Debug;
use std::pin::{pin, Pin};
use std::time::Duration;

use dpp::state_transition::identity_credit_transfer_transition::accessors::IdentityCreditTransferTransitionAccessorsV0;
use dpp::state_transition::identity_credit_withdrawal_transition::accessors::IdentityCreditWithdrawalTransitionAccessorsV0;
use tokio::time::timeout;

use super::*;
use crate::error::PaymentDelivery;
use crate::outbox::kind::{AddressCreditWithdrawal, AddressFundsTransfer};
use crate::test_support::outbox::{still_possible, ScriptedReads};
use crate::test_support::overlap::{assert_waits, begin, Pause};
use crate::test_support::prelude::*;
use crate::wallet::identity::network::{signed_credit_transfer, signed_withdrawal};
use crate::wallet::platform_addresses::{AddressSpend, InputSelection};
use crate::wallet::platform_wallet::address_spend::fixture::{
    Fixture, ACCOUNT, CORE_FEE_PER_BYTE, FEE_STRATEGY,
};
use crate::wallet::platform_wallet::identity_credit_spend::fixture::{
    transfer_of, withdrawal_of, Fixture as IdentityFixture, NONCE_ON_PLATFORM,
};
use crate::PlatformAddressChangeSet;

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

/// A spend that was noted and has not had its turn yet, while another one of the same request is
/// recorded, executes and is closed: it is told that the other one executed, and signs nothing.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_an_address_spend_that_another_overtook_before_its_turn() {
    let account_index = ACCOUNT;
    for spend in [
        AddressSpend::Transfer(AddressFundsTransfer { account_index }),
        AddressSpend::Withdrawal(AddressCreditWithdrawal { account_index }),
    ] {
        let mut fixture = Fixture::new().await;
        let reads = ScriptedReads::in_block(0, 0);
        let overtaken = fixture.wallet.begin_address_spend(spend).expect("noted");
        let other = match spend {
            AddressSpend::Transfer(_) => {
                fixture.expect_addresses_after().await;
                fixture.transfer_with(&reads, Ok(fixture.waited(0))).await
            }
            AddressSpend::Withdrawal(_) => {
                fixture.expect_input_after().await;
                fixture
                    .withdraw_with(&reads, Ok(fixture.waited_withdrawal(0)))
                    .await
            }
            #[cfg(feature = "shielded")]
            AddressSpend::Shield(_) => unreachable!("tested beside the shield"),
        };
        other.expect("executed");
        assert!(fixture.wallet.open_operations().is_empty());

        let refusal = fixture
            .wallet
            .spend_from_addresses(overtaken, InputSelection::Auto, async |_, _| {
                unreachable!("nothing is signed")
            })
            .await
            .unwrap_err();

        assert_matches!(
            refusal,
            PlatformWalletError::EarlierOperationExecuted { .. },
            "{spend:?}"
        );
        assert_eq!(refusal.payment_delivery(), PaymentDelivery::NotSent);
    }
}

/// `call` was noted as one for `intent` by the time it awaits anything, so it knows of every
/// other one that is recorded meanwhile.
async fn assert_noted_first<T: Debug>(
    wallet: &PlatformWallet,
    intent: IntentKey,
    call: impl Future<Output = WalletResult<T>>,
    case: &str,
) {
    let noted = || wallet.outbox().has_noted(wallet.wallet_id(), &intent);
    let mut call = Box::pin(call);
    assert!(!noted(), "{case}");

    begin(call.as_mut()).await;

    assert!(noted(), "{case} awaited something first");
    drop(call);
    assert!(!noted(), "{case}");
}

type SpendCall<'a> =
    Pin<Box<dyn Future<Output = WalletResult<Written<PlatformAddressChangeSet>>> + 'a>>;

/// With inputs the wallet chooses, a spend looks up the addresses of the account; signed with the
/// seed, it makes its signer. Neither comes before it is noted.
#[tokio::test(flavor = "multi_thread")]
async fn should_note_an_address_spend_before_it_awaits_anything() {
    let fixture = Fixture::new().await;
    let account_index = ACCOUNT;
    let transfer = AddressSpend::Transfer(AddressFundsTransfer { account_index });
    let withdrawal = AddressSpend::Withdrawal(AddressCreditWithdrawal { account_index });
    let named = || fixture.first_input();
    let calls: [(&str, AddressSpend, SpendCall<'_>); 6] = [
        (
            "a transfer",
            transfer,
            Box::pin(fixture.transfer_of(ACCOUNT, named())),
        ),
        (
            "an automatic transfer",
            transfer,
            Box::pin(fixture.transfer_of(ACCOUNT, InputSelection::Auto)),
        ),
        (
            "a transfer signed with the seed",
            transfer,
            Box::pin(fixture.transfer_with_the_seed()),
        ),
        (
            "a withdrawal",
            withdrawal,
            Box::pin(fixture.withdraw_of(ACCOUNT, named())),
        ),
        (
            "an automatic withdrawal",
            withdrawal,
            Box::pin(fixture.withdraw_of(ACCOUNT, InputSelection::Auto)),
        ),
        (
            "a withdrawal signed with the seed",
            withdrawal,
            Box::pin(fixture.withdraw_with_the_seed()),
        ),
    ];

    for (case, spend, call) in calls {
        assert_noted_first(&fixture.wallet, spend.intent_key(), call, case).await;
    }
}

/// A spend that was begun and is dropped, as when the host has no recovery phrase to give: it held
/// up no other one meanwhile, and nothing of it is left.
#[tokio::test(flavor = "multi_thread")]
async fn should_leave_nothing_behind_of_an_address_spend_that_was_only_begun() {
    let fixture = Fixture::new().await;
    let wallet = &fixture.wallet;
    let platform = wallet.platform();
    let account_index = ACCOUNT;
    let transfer = AddressSpend::Transfer(AddressFundsTransfer { account_index });
    let withdrawal = AddressSpend::Withdrawal(AddressCreditWithdrawal { account_index });
    let noted = |spend: AddressSpend| {
        wallet
            .outbox()
            .has_noted(wallet.wallet_id(), &spend.intent_key())
    };
    let begin_transfer = || {
        platform
            .begin_transfer(
                ACCOUNT,
                fixture.first_input(),
                fixture.outputs(),
                FEE_STRATEGY.to_vec(),
                None,
            )
            .expect("begun")
    };
    let begin_withdrawal = || {
        platform
            .begin_withdrawal(
                ACCOUNT,
                fixture.first_input(),
                Fixture::core_script(),
                CORE_FEE_PER_BYTE,
                FEE_STRATEGY.to_vec(),
                None,
            )
            .expect("begun")
    };

    let begun = (begin_transfer(), begin_withdrawal());
    assert!(noted(transfer) && noted(withdrawal));
    assert!(wallet.open_operations().is_empty());
    drop(begun);
    assert!(!noted(transfer) && !noted(withdrawal));

    let _held = (begin_transfer(), begin_withdrawal());
    fixture.transfer().await.expect_err("left unconfirmed");
    assert_eq!(fixture.signer.asked(), 1);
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

/// So is a transfer or a withdrawal of an identity's credits.
#[tokio::test(flavor = "multi_thread")]
async fn should_note_a_credit_spend_before_it_awaits_anything() {
    let fixture = IdentityFixture::new().await;
    let wallet = &fixture.wallet;
    let (transfer, withdrawal) = (
        transfer_of(fixture.identity_id).intent_key(),
        withdrawal_of(fixture.identity_id).intent_key(),
    );

    assert_noted_first(wallet, transfer, fixture.transfer(), "a transfer").await;
    assert_noted_first(wallet, withdrawal, fixture.withdraw(), "a withdrawal").await;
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
