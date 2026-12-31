//! Two top-ups of one identity, the second beginning before the first has recorded anything: the
//! identity is topped up once.

use std::pin::pin;

use super::super::SignedTopUp;
use super::*;
use crate::test_support::overlap::{assert_waits, Pause};

impl Fixture {
    /// A top-up as [`PlatformWallet::top_up_identity_from_addresses`] makes it, its proved reads
    /// answering as `reads`, `before_record` running between its look at the earlier operations
    /// and its record, and `send` in place of its send.
    async fn top_up_paused(
        &self,
        reads: &ScriptedReads,
        before_record: impl AsyncFnOnce() -> WalletResult<()>,
        send: impl AsyncFnOnce(SignedTopUp) -> WalletResult<ConfirmedTopUp>,
    ) -> WalletResult<u64> {
        self.wallet
            .top_up_identity_with(
                reads,
                &self.target,
                &[Gate::PlatformAddress(ADDRESS)],
                async |admission| {
                    before_record().await?;
                    self.wallet
                        .identity()
                        .sign_top_up_from_addresses(
                            admission,
                            &self.target,
                            [(ADDRESS, AMOUNT)],
                            &self.signer,
                            settings(),
                            TopUpScope::AnyIdentity,
                        )
                        .await
                },
                send,
            )
            .await
            .map(|topped_up| topped_up.value)
    }

    async fn send(&self, signed: SignedTopUp) -> WalletResult<ConfirmedTopUp> {
        self.wallet
            .identity()
            .send_signed_top_up(&self.wallet, signed, &self.signer)
            .await
    }

    /// Send `signed` and have its result confirmed, which the mock cannot prove.
    async fn send_confirmed(&self, signed: SignedTopUp) -> WalletResult<ConfirmedTopUp> {
        let (operation, _) = self
            .wallet
            .identity()
            .dispatch_top_up(
                &self.wallet,
                signed.reservation,
                &signed.raw,
                signed.settings,
                signed.version,
            )
            .await?;
        Ok(ConfirmedTopUp {
            address_infos: AddressInfos::default(),
            new_balance: NEW_BALANCE,
            wait: waited_at(ResponseMetadata::default()),
            operation,
        })
    }

    fn signatures(&self) -> usize {
        self.signer.calls.load(Ordering::SeqCst)
    }
}

/// The second call waits until the first is recorded, and no longer: it is refused by the first
/// one's record while that is signed and not sent yet.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_top_up_that_began_before_the_first_was_recorded() {
    let fixture = Fixture::new(true).await;
    let reads = ScriptedReads::answering(still_possible());
    let (before_record, before_send) = (Pause::default(), Pause::default());
    let mut first = pin!(fixture.top_up_paused(
        &reads,
        async || {
            before_record.hold().await;
            Ok(())
        },
        async |signed| {
            before_send.hold().await;
            fixture.send(signed).await
        },
    ));
    let mut second = pin!(fixture.top_up());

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
    first.await.expect_err("the mock cannot prove it");
    assert_eq!(fixture.signatures(), 1);
    assert_eq!(fixture.wallet.pending_operation().id, earlier.id);
}

/// However late the second call gets to look: the first has executed and is closed by then, so no
/// open operation is left to refuse it. It is told that the first executed, once.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_top_up_that_began_before_the_first_was_recorded_and_closed() {
    let fixture = Fixture::new(true).await;
    let reads = ScriptedReads::answering(still_possible());
    let before_record = Pause::default();
    let mut recorded = None;
    let mut first = Box::pin(fixture.top_up_paused(
        &reads,
        async || {
            before_record.hold().await;
            Ok(())
        },
        async |signed| {
            recorded = Some(fixture.wallet.pending_operation().id);
            fixture.send_confirmed(signed).await
        },
    ));
    let mut second = pin!(fixture.top_up());

    before_record.reached_by(first.as_mut()).await;
    assert_waits(second.as_mut()).await;
    before_record.release();
    assert_eq!(first.await.expect("confirmed"), NEW_BALANCE);
    assert!(fixture.wallet.open_operations().is_empty());
    let refusal = second.await.unwrap_err();

    let recorded = recorded.expect("recorded").to_string();
    assert_matches!(
        &refusal,
        PlatformWalletError::EarlierOperationExecuted { operation } if *operation == recorded
    );
    assert_eq!(refusal.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(fixture.signatures(), 1);

    // Asked again, the request is a new one.
    fixture.unconfirmed_top_up().await;
    assert_eq!(fixture.signatures(), 2);
}

/// A first call that fails before its record, or that the host cancels there, paid nothing and
/// leaves nothing: the one that waited goes ahead.
#[tokio::test(flavor = "multi_thread")]
async fn should_let_a_waiting_top_up_go_when_the_first_ends_before_its_record() {
    for cancelled in [false, true] {
        let fixture = Fixture::new(true).await;
        let reads = ScriptedReads::answering(still_possible());
        let before_record = Pause::default();
        let mut first = Box::pin(fixture.top_up_paused(
            &reads,
            async || {
                before_record.hold().await;
                Err(PlatformWalletError::AddressOperation("no nonces".into()))
            },
            async |_| unreachable!("nothing was signed"),
        ));
        let mut second = pin!(fixture.top_up());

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
        assert_eq!(fixture.signatures(), 1, "cancelled: {cancelled}");
        assert_eq!(fixture.wallet.open_operations().len(), 1);
    }
}
