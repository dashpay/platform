//! What a stop during a registration paid by an asset lock leaves of its lock. The refusals and the
//! delivery classes of a registration are tested with the lock's own manager
//! (`wallet::asset_lock::funded_lock_tests`).

use std::sync::Mutex;

use key_wallet::managed_account::transaction_record::{TransactionDirection, TransactionRecord};
use key_wallet::transaction_checking::TransactionType;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use super::*;
use crate::error::PaymentDelivery;
use crate::seed_for_mnemonic;
use crate::test_support::persisters::RecordingPersister;
use crate::test_support::prelude::*;
use crate::test_support::scenario::WalletScenario;
use crate::test_support::signing::MismatchedStoredKeys;
use crate::test_support::{fund_test_platform_wallet, WalletSigner, TEST_PLATFORM_WALLET_MNEMONIC};
use crate::wallet::asset_lock::funded_lock_tests::{
    relaying_to, resume, test_wallet_seed, track_lock_of, CountingSpvChannel,
};
use crate::wallet::asset_lock::tracked::AssetLockStatus;
use crate::wallet::identity::network::new_identity_keys;

const SLOT: u32 = 3;
const LOCK_DUFFS: u64 = 10_000_000;

/// A stage a registration reached, and the status its lock is stored with then.
type Left = (Stage, Option<AssetLockStatus>);

/// A wallet that has coins and relays through a channel that takes every send, on a network at the
/// latest protocol version where Platform answers no broadcast.
struct Fixture {
    wallet: PlatformWallet,
    core_signer: WalletSigner,
    left: Arc<Mutex<Vec<Left>>>,
}

impl Fixture {
    async fn new() -> Self {
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        fixtures::network_at_the_latest_protocol_version(&sdk).await;
        let persister = Arc::new(RecordingPersister::new());
        let wallet = WalletScenario::on(sdk)
            .seed(*seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").unwrap())
            .persisting_to(Arc::clone(&persister))
            .wallet()
            .await;
        let core_signer =
            fund_test_platform_wallet(wallet.wallet_manager(), &wallet.wallet_id(), 50_000_000)
                .await;
        let wallet = relaying_to(&wallet, &Arc::new(CountingSpvChannel::accepting()));
        let left: Arc<Mutex<Vec<Left>>> = Arc::default();
        let (seen, wallet_id) = (Arc::clone(&left), wallet.wallet_id());
        wallet.outbox().on_stage(move |stage| {
            let stored = persister
                .committed(&wallet_id)
                .into_iter()
                .filter_map(|changes| changes.asset_locks)
                .flat_map(|locks| locks.asset_locks.into_values())
                .map(|lock| lock.status)
                .next_back();
            seen.lock().unwrap().push((stage, stored));
        });
        Self {
            wallet,
            core_signer,
            left,
        }
    }

    /// Register at [`SLOT`] from `funding`. Nobody tells whether Platform got the registration.
    async fn register(&self, funding: AssetLockFunding) -> Vec<Left> {
        let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").unwrap();
        let latest = PlatformVersion::latest().protocol_version;
        let keys = new_identity_keys(&seed, Network::Testnet, SLOT, latest)
            .unwrap()
            .keys
            .into_iter()
            .map(|key| (key.key.id(), key.key))
            .collect();
        let error = self
            .wallet
            .register_identity_with_funding(
                funding,
                SLOT,
                keys,
                &MismatchedStoredKeys::holding_every_key(),
                &self.core_signer,
                test_wallet_seed(),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::MaybeSent,
            "{error:?}"
        );
        std::mem::take(&mut *self.left.lock().unwrap())
    }

    /// The lock's transaction is in a chain-locked block once it is sent.
    async fn chain_lock_what_is_sent(&self) {
        loop {
            tokio::time::sleep(Duration::from_millis(10)).await;
            let mut info = self.wallet.core().write_info().await.unwrap();
            let sent = info
                .tracked_asset_locks
                .values()
                .find(|lock| lock.status == AssetLockStatus::Broadcast)
                .cloned();
            let Some(sent) = sent else { continue };
            let record = TransactionRecord::new(
                sent.transaction,
                fixtures::BIP44,
                TransactionContext::InChainLockedBlock(BlockInfo::new(
                    120,
                    dashcore::BlockHash::all_zeros(),
                    0,
                )),
                TransactionType::Standard,
                TransactionDirection::Outgoing,
                vec![],
                vec![],
                0,
            );
            info.core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .unwrap()
                .transactions_mut()
                .insert(sent.out_point.txid, record);
            return;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn should_reach_each_stage_of_a_new_lock_with_its_row_already_stored() {
    let fixture = Fixture::new().await;
    let new_lock = AssetLockFunding::FromWalletBalance {
        amount_duffs: LOCK_DUFFS,
        account_index: 0,
        max_fee_duffs: None,
    };

    let (_, left) = tokio::join!(
        tokio::time::timeout(Duration::from_secs(60), fixture.chain_lock_what_is_sent()),
        fixture.register(new_lock)
    );

    assert_eq!(
        left,
        [
            (Stage::LockRowStored, Some(AssetLockStatus::Built)),
            (Stage::LockBroadcast, Some(AssetLockStatus::Built)),
            (Stage::LockProved, Some(AssetLockStatus::ChainLocked)),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn should_reach_only_the_proof_stage_with_a_resumed_lock_that_is_proved() {
    let fixture = Fixture::new().await;
    let (out_point, _) = track_lock_of(
        &fixture.wallet,
        &fixture.core_signer,
        AssetLockFundingType::IdentityRegistration,
        SLOT,
        LOCK_DUFFS,
        AssetLockStatus::ChainLocked,
    )
    .await;
    fixture.left.lock().unwrap().clear();

    let left = fixture.register(resume(out_point)).await;

    let stages: Vec<_> = left.into_iter().map(|(stage, _)| stage).collect();
    assert_eq!(stages, [Stage::LockProved]);
}
