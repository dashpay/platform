//! Two top-ups of one identity, the second beginning before the first has recorded anything: the
//! identity is topped up once.

use std::future::Future;
use std::pin::{pin, Pin};

use zeroize::Zeroizing;

use super::super::SignedTopUp;
use super::*;
use crate::test_support::overlap::{assert_waits, begin, Pause};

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
                self.wallet.arrive_for(top_up_intent_key(&self.target))?,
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

    /// A top-up the wallet chooses the inputs of, signed with its seed.
    async fn top_up_with_the_seed(&self) -> WalletResult<u64> {
        self.wallet
            .begin_top_up_from_account_addresses(&self.target, 0, AMOUNT, Some(1))?
            .send_with_p2pqkh_seed(Some(Zeroizing::new(SEED)), &self.signer, settings())
            .await
            .map(|topped_up| topped_up.value)
    }

    async fn top_up_automatic(&self) -> WalletResult<u64> {
        self.wallet
            .top_up_identity_from_account_addresses(
                &self.target,
                0,
                AMOUNT,
                Some(1),
                &self.signer,
                settings(),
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

/// A top-up that was noted and has not had its turn yet, while another one of the identity is
/// recorded, executes and is closed: it is told that the other one executed, and signs nothing.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_top_up_that_another_overtook_before_its_turn() {
    let fixture = Fixture::new(true).await;
    let reads = ScriptedReads::answering(still_possible());
    let overtaken = fixture
        .wallet
        .arrive_for(top_up_intent_key(&fixture.target))
        .expect("noted");
    let other = fixture
        .top_up_paused(
            &reads,
            async || Ok(()),
            async |signed| fixture.send_confirmed(signed).await,
        )
        .await;
    assert_eq!(other.expect("confirmed"), NEW_BALANCE);
    assert!(fixture.wallet.open_operations().is_empty());

    let refusal = fixture
        .wallet
        .top_up_identity_with(
            &reads,
            overtaken,
            &fixture.target,
            &[Gate::PlatformAddress(ADDRESS)],
            async |_| -> WalletResult<()> { unreachable!("nothing is signed") },
            async |()| unreachable!("nothing is sent"),
        )
        .await
        .unwrap_err();

    assert_matches!(
        refusal,
        PlatformWalletError::EarlierOperationExecuted { .. }
    );
    assert_eq!(refusal.payment_delivery(), PaymentDelivery::NotSent);
}

/// Every top-up is noted by the time it awaits anything, so it knows of every other one of the
/// identity that is recorded meanwhile. One signed with the seed makes its signer after that.
#[tokio::test(flavor = "multi_thread")]
async fn should_note_a_top_up_before_it_awaits_anything() {
    let fixture = Fixture::new(true).await;
    let wallet = &fixture.wallet;
    let intent = top_up_intent_key(&fixture.target);
    let noted = || wallet.outbox().has_noted(wallet.wallet_id(), &intent);
    let calls: [(&str, Pin<Box<dyn Future<Output = _>>>); 3] = [
        ("with named inputs", Box::pin(fixture.top_up())),
        ("automatic", Box::pin(fixture.top_up_automatic())),
        (
            "signed with the seed",
            Box::pin(fixture.top_up_with_the_seed()),
        ),
    ];

    for (case, mut call) in calls {
        assert!(!noted(), "{case}");
        begin(call.as_mut()).await;
        assert!(noted(), "{case}: awaited something first");
        drop(call);
    }
    assert!(!noted());
}

/// A top-up that was begun and is dropped, as when the host has no recovery phrase to give: it
/// held up no other one meanwhile, and nothing of it is left.
#[tokio::test(flavor = "multi_thread")]
async fn should_leave_nothing_behind_of_a_top_up_that_was_only_begun() {
    let fixture = Fixture::new(true).await;
    let wallet = &fixture.wallet;
    let intent = top_up_intent_key(&fixture.target);
    let noted = || wallet.outbox().has_noted(wallet.wallet_id(), &intent);

    let begun = wallet
        .begin_top_up_from_account_addresses(&fixture.target, 0, AMOUNT, Some(1))
        .expect("begun");
    assert!(noted());
    assert!(wallet.open_operations().is_empty());
    drop(begun);
    assert!(!noted());

    let _held = wallet
        .begin_top_up_from_account_addresses(&fixture.target, 0, AMOUNT, Some(1))
        .expect("begun");
    fixture.unconfirmed_top_up().await;
    assert_eq!(fixture.signatures(), 1);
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
