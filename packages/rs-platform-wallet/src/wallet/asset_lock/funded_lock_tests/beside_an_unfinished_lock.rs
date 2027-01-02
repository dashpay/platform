//! The rule about unfinished locks in the payments it guards: a registration, and a top-up of an
//! identity the wallet holds or does not hold.

use super::*;
use crate::broadcast_outcome::test_sdks::sdk_pinned_at;
use crate::changeset::PersistenceErrorKind;
use crate::test_support::RecordingPersister;
use crate::wallet::asset_lock::unfinished::identity_id_of;
use crate::wallet::asset_lock::unsent_locks::{
    keep_coins_of, new_identity_minimum_duffs, small_unsent_locks,
};
use crate::wallet::asset_lock::AssetLockStuckReason;
use dashcore::Txid;
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::consensus::basic::identity::IdentityAssetLockTransactionOutPointAlreadyConsumedError;
use futures::stream::{FuturesUnordered, StreamExt};
use futures::Future;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingAccount;
use AssetLockFundingType::{
    IdentityInvitation, IdentityRegistration, IdentityTopUp, IdentityTopUpNotBound,
};
use AssetLockStatus::{Built, ChainLocked, RecoveredFromChain};

mod payments_to_others;

const AMOUNT_DUFFS: u64 = 5_000_000;
/// The slot of the unfinished registrations, which no payment here asks for.
const EARLIER_SLOT: u32 = 7;
/// The slot of the identity the wallet holds.
const HELD_SLOT: u32 = 3;

fn held() -> Identity {
    fixtures::identity(identifier(1), BTreeMap::new())
}

fn foreign() -> Identity {
    fixtures::identity(identifier(2), BTreeMap::new())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Payment {
    Registration { slot: u32 },
    TopUpOfHeld,
    TopUpOfForeign,
}

const PAYMENTS: [Payment; 3] = [
    Payment::Registration { slot: 0 },
    Payment::TopUpOfHeld,
    Payment::TopUpOfForeign,
];

impl Payment {
    /// The kind of lock it funds, and what the lock is bound to.
    fn lock(self) -> (AssetLockFundingType, u32, Option<Identifier>) {
        match self {
            Self::Registration { .. } => (IdentityRegistration, EARLIER_SLOT, None),
            Self::TopUpOfHeld => (IdentityTopUp, HELD_SLOT, None),
            Self::TopUpOfForeign => (IdentityTopUpNotBound, 0, Some(foreign().id())),
        }
    }
}

fn exact_amount() -> AssetLockFunding {
    AssetLockFunding::FromWalletBalance {
        amount_duffs: AMOUNT_DUFFS,
        account_index: 0,
        max_fee_duffs: None,
    }
}

fn whole_account() -> AssetLockFunding {
    AssetLockFunding::DrainAccountBalance {
        account: AssetLockFundingAccount::Bip44 {
            account_index: ChildIndex::ZERO,
        },
        minimum_lock_duffs: None,
    }
}

fn latest_sdk() -> dash_sdk::Sdk {
    dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_initial_version(PlatformVersion::latest())
        .build()
        .unwrap()
}

/// `wait`, or a failure that says what did not happen instead of a test that never ends.
async fn in_time<T>(what: &str, wait: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .unwrap_or_else(|_| panic!("not in time: {what}"))
}

/// A wallet with one coin, whose sends go to `channel`.
struct Payer {
    _manager: Arc<PlatformWalletManager<RecordingPersister>>,
    wallet: Arc<PlatformWallet>,
    store: Arc<RecordingPersister>,
    relaying: PlatformWallet,
    signer: WalletSigner,
    channel: Arc<CountingSpvChannel>,
}

impl Payer {
    /// Every send is refused, and Platform gives no answer about any lock.
    async fn new() -> Self {
        Self::sending_to(CountingSpvChannel::default()).await
    }

    async fn sending_to(channel: CountingSpvChannel) -> Self {
        let payer = Self::on(latest_sdk(), channel).await;
        payer.answer_about_the_foreign_identity().await;
        payer
    }

    async fn answer_about_the_foreign_identity(&self) {
        network_at_the_latest_protocol_version(&self.wallet).await;
        // Once the network's version is proven, which decides how an identity is asked for.
        let mut sdk = self.wallet.sdk().clone();
        sdk.mock()
            .expect_fetch(foreign().id(), Some(foreign()))
            .await
            .unwrap();
    }

    async fn on(sdk: dash_sdk::Sdk, channel: CountingSpvChannel) -> Self {
        let store =
            RecordingPersister::new().attesting(PersistenceCapabilities::IDENTITY_RECIPIENT_TOP_UP);
        Self::storing_in(store, sdk, channel).await
    }

    async fn storing_in(
        store: RecordingPersister,
        sdk: dash_sdk::Sdk,
        channel: CountingSpvChannel,
    ) -> Self {
        let store = Arc::new(store);
        let (manager, wallet_id) = test_platform_wallet_manager_on(sdk, Arc::clone(&store)).await;
        let wallet = manager.registered_wallet(&wallet_id).await;
        let signer =
            fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 50_000_000).await;
        wallet
            .wallet_manager()
            .write()
            .await
            .info_mut(&wallet_id)
            .identity_manager
            .add_identity_unstored(held(), HELD_SLOT, wallet_id)
            .unwrap();
        let channel = Arc::new(channel);
        Self {
            relaying: relaying_to(&wallet, &channel),
            _manager: manager,
            wallet,
            store,
            signer,
            channel,
        }
    }

    /// Track a lock an earlier payment like `payment` left unfinished.
    async fn left_unfinished(
        &self,
        payment: Payment,
        tag: u8,
        status: AssetLockStatus,
    ) -> OutPoint {
        let (funding_type, identity_index, identity_recipient) = payment.lock();
        let out_point = OutPoint::new(Txid::from([tag; 32]), 0);
        self.wallet
            .wallet_manager()
            .write()
            .await
            .info_mut(&self.wallet.wallet_id())
            .tracked_asset_locks
            .insert(
                out_point,
                TrackedAssetLock {
                    identity_recipient,
                    platform_address_recipients: None,
                    operation_id: None,
                    shielded_recipient: None,
                    minimum_recipient_credits: None,
                    out_point,
                    transaction: fixtures::transaction(3, vec![], vec![]),
                    account_index: 0,
                    funding_type,
                    identity_index,
                    amount: AMOUNT_DUFFS,
                    status,
                    proof: Some(AssetLockProof::Chain(ChainAssetLockProof {
                        core_chain_locked_height: 42,
                        out_point,
                    })),
                },
            );
        out_point
    }

    /// A registration lock an earlier process only built, with the wallet's one coin, as a load
    /// finds it and the catch-up leaves it: too small to send.
    async fn left_unsent(&self) -> OutPoint {
        let needed = new_identity_minimum_duffs(Network::Testnet, LATEST_VERSION).unwrap();
        let (out_point, _path) = track_lock_of(
            &self.wallet,
            &self.signer,
            IdentityRegistration,
            EARLIER_SLOT,
            needed - 1,
            Built,
        )
        .await;
        let mut wallets = self.wallet.wallet_manager().write().await;
        let info = wallets.info_mut(&self.wallet.wallet_id());
        // What the earlier process had reserved is not reserved any more.
        let transaction = &info.tracked_asset_locks[&out_point].transaction;
        for account in info.core_wallet.accounts.all_funding_accounts() {
            account.release_reservation(transaction);
        }
        let inputs = transaction.input.iter().map(|input| input.previous_output);
        info.generation.observe_spent(inputs);
        let small = small_unsent_locks(&info.core_wallet, &info.tracked_asset_locks);
        let small = small.iter().map(|lock| &info.tracked_asset_locks[lock]);
        info.unsent_locks = keep_coins_of(&mut info.core_wallet, small);
        self.relaying
            .identity()
            .asset_locks
            .set_asset_lock_stuck_reason_for_test(out_point, AssetLockStuckReason::BelowMinimum);
        out_point
    }

    /// Send the lock of `payment` and stop there, as a process that dies does. The network
    /// chain-locks it afterwards. Only on a channel that accepts it.
    async fn interrupted(&self, payment: Payment) -> OutPoint {
        {
            let mut paying = std::pin::pin!(self.pay(payment, exact_amount()));
            in_time("the send", async {
                while self.sends() == 0 {
                    tokio::select! {
                        biased;
                        ended = &mut paying => panic!("ended before the send: {ended}"),
                        () = tokio::time::sleep(Duration::from_millis(1)) => {}
                    }
                }
            })
            .await;
        }
        let mut wallets = self.wallet.wallet_manager().write().await;
        let locks = &mut wallets
            .info_mut(&self.wallet.wallet_id())
            .tracked_asset_locks;
        assert_eq!(locks.len(), 1);
        let (out_point, lock) = locks.iter_mut().next().unwrap();
        lock.status = ChainLocked;
        lock.proof = Some(AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 42,
            out_point: *out_point,
        }));
        *out_point
    }

    async fn pay(&self, payment: Payment, funding: AssetLockFunding) -> PlatformWalletError {
        match payment {
            Payment::Registration { slot } => {
                let seed = resolve_test_wallet_seed().unwrap();
                let keys = new_identity_keys(&seed, self.wallet.network(), slot, LATEST_VERSION)
                    .unwrap()
                    .keys
                    .into_iter()
                    .map(|key| (key.key.id(), key.key))
                    .collect();
                fixtures::answer_for_the_keys(self.wallet.sdk(), &keys, None).await;
                self.relaying
                    .register_identity_with_funding(
                        funding,
                        slot,
                        keys,
                        &KeylessSigner,
                        &self.signer,
                        test_wallet_seed(),
                        None,
                    )
                    .await
                    .map(drop)
            }
            Payment::TopUpOfHeld => self
                .relaying
                .identity()
                .top_up_identity_with_funding(&held().id(), funding, &self.signer, None)
                .await
                .map(drop),
            Payment::TopUpOfForeign => self
                .relaying
                .identity()
                .top_up_external_identity_with_funding(
                    &foreign().id(),
                    funding,
                    &self.signer,
                    None,
                    None,
                )
                .await
                .map(drop),
        }
        .expect_err("nothing here is answered by Platform")
    }

    async fn tracked(&self) -> Vec<TrackedAssetLock> {
        let wallets = self.wallet.wallet_manager().read().await;
        wallets
            .info(&self.wallet.wallet_id())
            .tracked_asset_locks
            .values()
            .cloned()
            .collect()
    }

    fn sends(&self) -> usize {
        self.channel.sends.load(Ordering::SeqCst)
    }

    /// Assert that `payment` was refused beside `locks`, in the class its payer needs.
    fn assert_refused(&self, error: &PlatformWalletError, payment: Payment, locks: &[OutPoint]) {
        assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::UnfinishedAssetLocks { out_points, .. } if out_points == locks,
            "{payment:?}"
        );
        let delivery = match payment {
            Payment::Registration { .. } => PaymentDelivery::NotSent,
            Payment::TopUpOfHeld | Payment::TopUpOfForeign => PaymentDelivery::LockHeld(locks[0]),
        };
        assert_eq!(error.payment_delivery(), delivery, "{payment:?}");
    }

    /// Assert that a new lock was built and handed to the network, which refused it.
    fn assert_sent(&self, error: &PlatformWalletError, sends: usize) {
        assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::TransactionBroadcast(_)
        );
        assert_eq!(self.sends(), sends);
    }
}

#[tokio::test]
async fn should_build_nothing_beside_an_unfinished_lock_until_the_user_acknowledged_it() {
    for payment in PAYMENTS {
        for funding in [exact_amount, whole_account] {
            let payer = Payer::new().await;
            let earlier = payer.left_unfinished(payment, 0x71, ChainLocked).await;
            payer.store.clear_stored();

            let refused = payer.pay(payment, funding()).await;

            payer.assert_refused(&refused, payment, &[earlier]);
            assert_eq!(payer.sends(), 0);
            // Neither a row nor the pool of a used funding key.
            assert!(payer.store.stored().is_empty(), "{payment:?}");
            assert_eq!(payer.tracked().await.len(), 1);

            payer
                .relaying
                .identity()
                .acknowledge_unfinished_lock(&earlier)
                .await
                .unwrap();
            // From the wallet's one coin, which the refusal left free.
            let sent = payer.pay(payment, funding()).await;
            payer.assert_sent(&sent, 1);

            let later = payer.left_unfinished(payment, 0x72, ChainLocked).await;
            let refused = payer.pay(payment, funding()).await;
            payer.assert_refused(&refused, payment, &[later]);
            assert_eq!(payer.sends(), 1);
        }
    }
}

/// The wallet's one coin is kept for a lock it does not send, until the user gives that lock up.
#[tokio::test]
async fn should_pay_with_the_coins_of_an_unsent_lock_once_the_user_gave_it_up() {
    let payer = Payer::new().await;
    let unsent = payer.left_unsent().await;
    let identity = payer.relaying.identity();
    let refused = payer.pay(PAYMENTS[0], exact_amount()).await;
    payer.assert_refused(&refused, PAYMENTS[0], &[unsent]);
    // To pay beside it is not to give it up.
    identity.acknowledge_unfinished_lock(&unsent).await.unwrap();
    let without_coins = payer.pay(PAYMENTS[0], exact_amount()).await;
    assert_eq!(without_coins.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(payer.sends(), 0);

    payer.store.fail_next_store(PersistenceErrorKind::Fatal);
    assert_matches!(
        identity.asset_locks.give_up_unsent_lock(&unsent).await,
        Err(PlatformWalletError::PersisterStore(_))
    );
    assert_eq!(payer.tracked().await.len(), 1, "it stays as it was");
    payer.store.clear_stored();

    identity
        .asset_locks
        .give_up_unsent_lock(&unsent)
        .await
        .unwrap();

    assert!(payer.tracked().await.is_empty());
    let stored = payer.store.stored_changesets().into_iter();
    let removed = stored.flat_map(|changes| changes.asset_locks.unwrap_or_default().removed);
    assert_eq!(removed.collect::<Vec<_>>(), [unsent]);
    let sent = payer.pay(PAYMENTS[0], exact_amount()).await;
    payer.assert_sent(&sent, 1);
    assert_matches!(
        identity.asset_locks.give_up_unsent_lock(&unsent).await,
        Err(PlatformWalletError::AssetLockNotTracked(_))
    );
}

#[tokio::test]
async fn should_not_give_up_a_lock_that_may_still_pay() {
    let payer = Payer::new().await;
    let unsent = payer.left_unsent().await;
    let locks = &payer.relaying.identity().asset_locks;
    let refuses = async |why: &str| {
        let refused = locks.give_up_unsent_lock(&unsent).await;
        assert_matches!(
            refused,
            Err(PlatformWalletError::InvalidParameter(_)),
            "{why}"
        );
        assert_eq!(payer.tracked().await.len(), 1, "{why}");
    };

    let resume = locks.claim_resume_dispatch(unsent);
    refuses("a resume has it").await;
    drop(resume);

    locks.set_asset_lock_stuck_reason_for_test(unsent, AssetLockStuckReason::SendUnconfirmed);
    refuses("the wallet still tries to send it").await;
    locks.set_asset_lock_stuck_reason_for_test(unsent, AssetLockStuckReason::BelowMinimum);

    let transaction = payer.tracked().await[0].transaction.clone();
    let ledger = payer.relaying.identity().core.ledger();
    fixtures::observe(ledger, &transaction, TransactionContext::Mempool).await;
    refuses("the wallet saw it on the network").await;
}

/// Both are let through before either has built its lock, so only the check at the build can
/// refuse the second.
#[tokio::test]
async fn should_refuse_one_of_two_top_ups_started_at_once() {
    for payment in [Payment::TopUpOfHeld, Payment::TopUpOfForeign] {
        for funding in [exact_amount, whole_account] {
            let payer = Payer::sending_to(CountingSpvChannel::accepting()).await;
            let operations = &payer.relaying.identity().asset_locks.operations;
            let building = Arc::clone(&operations.build_persist_serial)
                .lock_owned()
                .await;

            let mut paying: FuturesUnordered<_> =
                (0..2).map(|_| payer.pay(payment, funding())).collect();
            in_time("both payments at the build", async {
                while operations.build_serial_gate.load(Ordering::SeqCst) < 2 {
                    tokio::select! {
                        biased;
                        ended = paying.next() => panic!("ended before the build: {ended:?}"),
                        () = tokio::time::sleep(Duration::from_millis(1)) => {}
                    }
                }
            })
            .await;
            drop(building);

            // The other one waits for the proof of its lock.
            let refused = in_time("the refusal", paying.next()).await.unwrap();
            let tracked = payer.tracked().await;
            assert_eq!(tracked.len(), 1);
            payer.assert_refused(&refused, payment, &[tracked[0].out_point]);
            assert!(payer.sends() <= 1);
        }
    }
}

/// Before the first has built its lock there is none to name, so the second is only told to wait.
/// Its slot is given back.
#[tokio::test]
async fn should_refuse_a_registration_while_another_one_builds_its_lock() {
    let payer = Payer::sending_to(CountingSpvChannel::accepting()).await;
    let identity = payer.relaying.identity();
    for slot in 0..2 {
        let reserved = identity.reserve_next_identity_slot().await.unwrap();
        assert_eq!(reserved.keep(), slot);
    }
    let operations = &identity.asset_locks.operations;
    let building = Arc::clone(&operations.build_persist_serial)
        .lock_owned()
        .await;
    let mut first = std::pin::pin!(payer.pay(Payment::Registration { slot: 0 }, exact_amount()));
    in_time("the first at the build", async {
        while operations.build_serial_gate.load(Ordering::SeqCst) < 1 {
            tokio::select! {
                biased;
                ended = &mut first => panic!("ended before the build: {ended}"),
                () = tokio::time::sleep(Duration::from_millis(1)) => {}
            }
        }
    })
    .await;

    let second = Payment::Registration { slot: 1 };
    let refused = in_time("the refusal", payer.pay(second, exact_amount())).await;

    assert_matches!(&refused, PlatformWalletError::InvalidParameter(reason)
        if reason.contains("is being prepared"));
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(identity.held_identity_slots(), [0]);
    assert!(payer.tracked().await.is_empty());
    drop(building);
}

/// Whether the earlier lock can still be resumed or not: the slot is not its own.
#[tokio::test]
async fn should_give_back_the_slot_of_a_registration_refused_beside_an_unfinished_lock() {
    for status in [ChainLocked, RecoveredFromChain] {
        let payer = Payer::new().await;
        let earlier = payer
            .left_unfinished(Payment::Registration { slot: 0 }, 0x71, status)
            .await;
        let reserve = || async {
            let reserved = payer
                .relaying
                .identity()
                .reserve_next_identity_slot()
                .await
                .unwrap();
            reserved.keep()
        };
        let slot = reserve().await;
        let payment = Payment::Registration { slot };

        let refused = payer.pay(payment, exact_amount()).await;

        payer.assert_refused(&refused, payment, &[earlier]);
        assert_eq!(
            payer.relaying.identity().held_identity_slots(),
            Vec::<u32>::new()
        );
        assert_eq!(reserve().await, slot);
    }
}

#[tokio::test]
async fn should_resume_a_lock_beside_another_unfinished_one() {
    for payment in PAYMENTS {
        let payer = Payer::sending_to(CountingSpvChannel::accepting()).await;
        let resumed = payer.interrupted(payment).await;
        payer.left_unfinished(payment, 0x71, ChainLocked).await;

        let error = payer.pay(payment, resume(resumed)).await;

        // It got as far as Platform, which has no answer here.
        assert!(
            !matches!(
                error.dispatched_source(),
                PlatformWalletError::UnfinishedAssetLocks { .. }
            ),
            "{payment:?} {error}"
        );
        assert_ne!(error.payment_delivery(), PaymentDelivery::NotSent);
    }
}

/// The user would agree to pay twice, and then learn that nothing can be paid here.
#[tokio::test]
async fn should_refuse_a_top_up_the_store_cannot_keep_before_it_asks_the_rule() {
    let payer = Payer::storing_in(
        RecordingPersister::new(),
        latest_sdk(),
        CountingSpvChannel::default(),
    )
    .await;
    payer.answer_about_the_foreign_identity().await;
    payer
        .left_unfinished(Payment::TopUpOfForeign, 0x71, ChainLocked)
        .await;

    let error = payer.pay(Payment::TopUpOfForeign, exact_amount()).await;

    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::Persistence(_)
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(payer.sends(), 0);
}

/// The caller of the low-level build decides itself, and an invitation is a new voucher each time.
#[tokio::test]
async fn should_not_apply_the_rule_to_a_low_level_build() {
    for funding_type in [IdentityRegistration, IdentityTopUp, IdentityInvitation] {
        let payer = Payer::new().await;
        for (tag, payment) in (0x71..).zip(PAYMENTS) {
            payer.left_unfinished(payment, tag, ChainLocked).await;
        }

        let error = payer
            .relaying
            .identity()
            .asset_locks
            .create_funded_asset_lock_proof(AMOUNT_DUFFS, 0, funding_type, HELD_SLOT, &payer.signer)
            .await
            .unwrap_err();

        payer.assert_sent(&error, 1);
    }
}

/// The build cannot ask the network again, so it goes by what the first look learned.
#[tokio::test]
async fn should_send_a_top_up_beside_a_recovered_one_the_network_cannot_settle() {
    let payer = Payer::on(sdk_pinned_at(15), CountingSpvChannel::default()).await;
    payer
        .left_unfinished(Payment::TopUpOfHeld, 0x71, RecoveredFromChain)
        .await;

    let sent = payer.pay(Payment::TopUpOfHeld, exact_amount()).await;

    payer.assert_sent(&sent, 1);
}

/// The user may be repeating the registration that went through: nothing is paid until they have
/// seen its identity and ask again.
#[tokio::test]
async fn should_register_another_identity_only_once_the_user_was_told_of_a_used_lock() {
    let payer = Payer::new().await;
    let used = payer
        .left_unfinished(Payment::Registration { slot: 0 }, 0x71, ChainLocked)
        .await;
    let earlier = fixtures::identity(
        identity_id_of(&used),
        classical_keys_at(&payer.wallet, EARLIER_SLOT),
    );
    let mut sdk = payer.wallet.sdk().clone();
    sdk.mock()
        .expect_fetch(used, Some(StoredAssetLockInfo::FullyConsumed))
        .await
        .unwrap()
        .expect_fetch(earlier.id(), Some(earlier.clone()))
        .await
        .unwrap();

    let payment = Payment::Registration { slot: 0 };

    let told = payer.pay(payment, exact_amount()).await;

    assert_matches!(&told, PlatformWalletError::EarlierAssetLocksUsed { out_points }
        if *out_points == [used]);
    assert_eq!(told.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(payer.sends(), 0);
    assert_eq!(payer.tracked().await.len(), 1);
    assert_eq!(
        payer.relaying.identity().held_identity_slots(),
        Vec::<u32>::new()
    );
    {
        let wallets = payer.wallet.wallet_manager().read().await;
        assert_eq!(
            wallets
                .info(&payer.wallet.wallet_id())
                .identity_manager
                .identity_id_at_index(&payer.wallet.wallet_id(), EARLIER_SLOT),
            Some(earlier.id())
        );
    }

    let sent = payer.pay(payment, exact_amount()).await;
    payer.assert_sent(&sent, 1);
}

#[tokio::test]
async fn should_top_up_again_only_once_the_user_was_told_of_a_used_lock() {
    for payment in [Payment::TopUpOfHeld, Payment::TopUpOfForeign] {
        let payer = Payer::new().await;
        let used = payer.left_unfinished(payment, 0x71, ChainLocked).await;
        let mut sdk = payer.wallet.sdk().clone();
        sdk.mock()
            .expect_fetch(used, Some(StoredAssetLockInfo::FullyConsumed))
            .await
            .unwrap();

        let told = payer.pay(payment, exact_amount()).await;

        assert_matches!(&told, PlatformWalletError::EarlierAssetLocksUsed { out_points }
            if *out_points == [used], "{payment:?}");
        assert_eq!(payer.sends(), 0);

        let sent = payer.pay(payment, exact_amount()).await;
        payer.assert_sent(&sent, 1);
    }
}

/// The report alone does not tell the user that the top-up went through, and it leaves the row
/// with the status of a lock recovered from the chain.
#[tokio::test]
async fn should_tell_of_a_used_lock_that_a_node_only_reported_used_before() {
    for payment in [Payment::TopUpOfHeld, Payment::TopUpOfForeign] {
        let store = RecordingPersister::new().attesting(
            PersistenceCapabilities::IDENTITY_RECIPIENT_TOP_UP
                .union(PersistenceCapabilities::ASSET_LOCK_RECONCILIATION),
        );
        let payer = Payer::storing_in(store, latest_sdk(), CountingSpvChannel::default()).await;
        payer.answer_about_the_foreign_identity().await;
        let submitted = payer.left_unfinished(payment, 0x71, ChainLocked).await;
        let proof = payer.tracked().await.remove(0).proof.unwrap();
        let reported = dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
            IdentityAssetLockTransactionOutPointAlreadyConsumedError::new(
                submitted.txid,
                submitted.vout as usize,
            )
            .into(),
        )));

        let unconfirmed = payer
            .relaying
            .identity()
            .asset_locks
            .reconcile_asset_lock_submit_result::<()>(Err(reported), &submitted, &proof, None)
            .await
            .unwrap_err();

        assert_matches!(
            unconfirmed,
            PlatformWalletError::AssetLockAlreadyConsumed(_)
        );
        assert_eq!(payer.tracked().await[0].status, RecoveredFromChain);
        let mut sdk = payer.wallet.sdk().clone();
        sdk.mock()
            .expect_fetch(submitted, Some(StoredAssetLockInfo::FullyConsumed))
            .await
            .unwrap();

        let told = payer.pay(payment, exact_amount()).await;

        assert_matches!(&told, PlatformWalletError::EarlierAssetLocksUsed { out_points }
            if *out_points == [submitted], "{payment:?}");
        assert_eq!(payer.sends(), 0);

        let sent = payer.pay(payment, exact_amount()).await;
        payer.assert_sent(&sent, 1);
    }
}
