//! The rule in a payment from Core to someone else's Platform address.

use super::*;
use crate::changeset::PlatformAddressRecipients;
use crate::wallet::PlatformAddressWallet;
use std::sync::Mutex;
use AssetLockFundingType::AssetLockAddressTopUp;

/// The last version at which Platform credits the P2PKH addresses used here.
const VERSION_WITH_P2PKH: u32 = 15;

/// A wallet that pays from Core to Platform addresses over its relaying channel.
struct AddressPayer {
    payer: Payer,
    addresses: PlatformAddressWallet,
    /// Someone else's address with an amount, and the wallet's own for the rest.
    recipients: PlatformAddressRecipients,
}

impl AddressPayer {
    async fn sending_to(channel: CountingSpvChannel) -> Self {
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_initial_version(PlatformVersion::get(VERSION_WITH_P2PKH).unwrap())
            .build()
            .unwrap();
        sdk.mock_verified_protocol_version(VERSION_WITH_P2PKH)
            .unwrap();
        let store = RecordingPersister::new()
            .attesting(PersistenceCapabilities::EXTERNAL_PLATFORM_ADDRESS_FUNDING);
        let payer = Payer::storing_in(store, sdk, channel).await;
        let change = payer
            .wallet
            .platform()
            .next_unused_receive_address(PlatformPaymentAccountKey {
                account: ChildIndex::ZERO,
                key_class: ChildIndex::ZERO,
            })
            .await
            .unwrap();
        let recipients = PlatformAddressRecipients::new(BTreeMap::from([
            (PlatformAddress::P2pkh([0x77; 20]), Some(1_000_000)),
            (change, None),
        ]))
        .unwrap();
        let mut addresses = payer.relaying.platform().clone();
        addresses.asset_locks = Arc::clone(&payer.relaying.identity().asset_locks);
        Self {
            payer,
            addresses,
            recipients,
        }
    }

    /// Pay the recipients, and return the locks that were built for it.
    async fn pay(&self, funding: AssetLockFunding) -> (PlatformWalletError, Vec<OutPoint>) {
        let built = Mutex::new(Vec::new());
        let observer = |out_point| built.lock().unwrap().push(out_point);
        let error = self
            .addresses
            .fund_from_asset_lock_external(
                funding,
                0,
                self.recipients.as_map().clone(),
                &KeylessSigner,
                &self.payer.signer,
                None,
                Some(&observer),
            )
            .await
            .expect_err("nothing here is answered by Platform");
        (error, built.into_inner().unwrap())
    }
}

impl Payer {
    /// Track a lock that an earlier payment to an address left unfinished.
    async fn left_unfinished_to_an_address(
        &self,
        edit: impl FnOnce(&mut TrackedAssetLock),
    ) -> OutPoint {
        let out_point = self
            .left_unfinished(Payment::TopUpOfForeign, 0x71, ChainLocked)
            .await;
        let mut wallets = self.wallet.wallet_manager().write().await;
        let row = wallets
            .info_mut(&self.wallet.wallet_id())
            .tracked_asset_locks
            .get_mut(&out_point)
            .unwrap();
        row.identity_recipient = None;
        edit(row);
        out_point
    }
}

fn assert_not_sent_beside(error: &PlatformWalletError, lock: OutPoint) {
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::UnfinishedAssetLocks { out_points, .. } if *out_points == [lock]
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}

#[tokio::test]
async fn should_build_no_second_lock_for_a_repeated_payment_to_a_platform_address() {
    let payer = AddressPayer::sending_to(CountingSpvChannel::default()).await;
    let recipients = payer.recipients.clone();
    let earlier = payer
        .payer
        .left_unfinished_to_an_address(|row| {
            row.funding_type = AssetLockAddressTopUp;
            row.platform_address_recipients = Some(recipients);
        })
        .await;

    for funding in [exact_amount(), whole_account()] {
        let (refused, built) = payer.pay(funding).await;

        assert_not_sent_beside(&refused, earlier);
        assert_eq!(built, []);
        assert_eq!(payer.payer.sends(), 0);
        assert_eq!(payer.payer.tracked().await.len(), 1);
    }

    payer
        .payer
        .relaying
        .identity()
        .acknowledge_unfinished_lock(&earlier)
        .await
        .unwrap();
    let (sent, built) = payer.pay(exact_amount()).await;

    payer.payer.assert_sent(&sent, 1);
    assert_eq!(built.len(), 1);
}

/// An own address pays nobody twice, and a wallet may split its funds over many locks.
#[tokio::test]
async fn should_fund_an_own_platform_address_beside_any_unfinished_lock() {
    let payer = AddressPayer::sending_to(CountingSpvChannel::default()).await;
    let recipients = payer.recipients.clone();
    payer
        .payer
        .left_unfinished_to_an_address(|row| {
            row.funding_type = AssetLockAddressTopUp;
            row.platform_address_recipients = Some(recipients);
        })
        .await;
    let own = BTreeMap::from([(*payer.recipients.remainder().unwrap(), None)]);

    let sent = payer
        .addresses
        .fund_from_asset_lock(
            exact_amount(),
            0,
            own,
            vec![],
            &KeylessSigner,
            &payer.payer.signer,
            None,
            None,
        )
        .await
        .expect_err("the network refuses the lock");

    payer.payer.assert_sent(&sent, 1);
}

/// The two payments share an address that gets an amount, but it is the wallet's own.
#[tokio::test]
async fn should_pay_someone_else_beside_a_lock_that_shares_only_an_own_address() {
    let mut payer = AddressPayer::sending_to(CountingSpvChannel::default()).await;
    let change = *payer.recipients.remainder().unwrap();
    let own = payer
        .payer
        .wallet
        .wallet_manager()
        .read()
        .await
        .info(&payer.payer.wallet.wallet_id())
        .core_wallet
        .platform_payment_managed_account_at_index(ChildIndex::ZERO)
        .unwrap()
        .addresses
        .all_addresses()
        .into_iter()
        .map(|address| PlatformAddress::try_from(address).unwrap())
        .find(|address| *address != change)
        .unwrap();
    let paying = |payee| {
        PlatformAddressRecipients::new(BTreeMap::from([
            (PlatformAddress::P2pkh([payee; 20]), Some(1_000_000)),
            (own, Some(1_000_000)),
            (change, None),
        ]))
        .unwrap()
    };
    let earlier = payer
        .payer
        .left_unfinished_to_an_address(|row| {
            row.funding_type = AssetLockAddressTopUp;
            row.platform_address_recipients = Some(paying(0x78));
        })
        .await;

    payer.recipients = paying(0x78);
    let (refused, _) = payer.pay(exact_amount()).await;
    assert_not_sent_beside(&refused, earlier);

    payer.recipients = paying(0x77);
    let (sent, built) = payer.pay(exact_amount()).await;
    payer.payer.assert_sent(&sent, 1);
    assert_eq!(built.len(), 1);
}

/// Both are let through before either has built its lock, so only the check at the build can
/// refuse the second.
#[tokio::test]
async fn should_refuse_one_of_two_payments_to_a_platform_address_started_at_once() {
    for funding in [exact_amount, whole_account] {
        let payer = AddressPayer::sending_to(CountingSpvChannel::accepting()).await;
        let operations = &payer.addresses.asset_locks.operations;
        let building = Arc::clone(&operations.build_persist_serial)
            .lock_owned()
            .await;

        let mut paying: FuturesUnordered<_> = (0..2).map(|_| payer.pay(funding())).collect();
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
        let (refused, built) = in_time("the refusal", paying.next()).await.unwrap();
        let tracked = payer.payer.tracked().await;
        assert_eq!(tracked.len(), 1);
        assert_not_sent_beside(&refused, tracked[0].out_point);
        assert_eq!(built, []);
        assert!(payer.payer.sends() <= 1);
    }
}
