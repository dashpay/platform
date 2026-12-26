use super::*;
use crate::broadcast_outcome::test_sdks;
use crate::changeset::PlatformAddressRecipients;
use crate::test_support::prelude::*;
use crate::test_support::{test_platform_wallet_manager_on, RecordingPersister};
use crate::wallet::asset_lock::funding_account::funding_account_type;
use crate::wallet::asset_lock::sync::reconstruction::reconstruct_tracked_asset_locks;
use crate::wallet::identity::network::classical_new_identity_keys;
use dash_sdk::dapi_grpc::platform::v0::GetAssetLockOutpointInfoRequest;
use dash_sdk::platform::Query;
use dashcore::blockdata::transaction::special_transaction::asset_lock::AssetLockPayload;
use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
use dashcore::{BlockHash, Transaction, TxOut, Txid};
use dpp::asset_lock::reduced_asset_lock_value::AssetLockValue;
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use key_wallet::managed_account::transaction_record::{TransactionDirection, TransactionRecord};
use key_wallet::transaction_checking::transaction_router::TransactionType;
use std::time::Instant;
use AssetLockFundingType::{
    AssetLockAddressTopUp, AssetLockShieldedAddressTopUp, IdentityInvitation, IdentityRegistration,
    IdentityTopUpNotBound,
};
use AssetLockStatus::{Broadcast, Built, ChainLocked, Consumed, RecoveredFromChain};
use StoredAssetLockInfo::{FullyConsumed, NotPresent, PartiallyConsumed};

/// When the tests run their first pass.
const START: u64 = 1_800_000_000;
/// More than any wait between two reads.
const LATER: u64 = 3_600;

fn partly_used() -> StoredAssetLockInfo {
    PartiallyConsumed(
        AssetLockValue::new(100, Vec::new(), 40, Vec::new(), PlatformVersion::latest()).unwrap(),
    )
}

/// A wallet restored from its phrase, on a network that answers what the test tells it to.
struct Restored {
    manager: Arc<PlatformWalletManager<RecordingPersister>>,
    wallet: Arc<PlatformWallet>,
    persister: Arc<RecordingPersister>,
    sdk: dash_sdk::Sdk,
}

impl Restored {
    async fn wallet() -> Self {
        Self::wallet_on(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .with_version(PlatformVersion::latest())
                .build()
                .unwrap(),
        )
        .await
    }

    async fn wallet_on(sdk: dash_sdk::Sdk) -> Self {
        let persister = Arc::new(RecordingPersister::new());
        let (manager, wallet_id) =
            test_platform_wallet_manager_on(sdk.clone(), Arc::clone(&persister)).await;
        Self {
            wallet: manager.registered_wallet(&wallet_id).await,
            manager,
            persister,
            sdk,
        }
    }

    /// The chain scan finds a chain-locked lock of `funding_type` this wallet made, `nonce`
    /// telling it apart from the others of that type.
    async fn scan_finds(&self, funding_type: AssetLockFundingType, nonce: u32) -> OutPoint {
        let account_type = funding_account_type(funding_type, ChildIndex::ZERO);
        let script_pubkey = {
            let wallets = self.wallet.wallet_manager().read().await;
            let accounts = &wallets.info(&self.wallet.wallet_id()).core_wallet.accounts;
            let account = match funding_type {
                IdentityRegistration => accounts.identity_registration.as_ref(),
                IdentityTopUpNotBound => accounts.identity_topup_not_bound.as_ref(),
                IdentityInvitation => accounts.identity_invitation.as_ref(),
                AssetLockAddressTopUp => accounts.asset_lock_address_topup.as_ref(),
                AssetLockShieldedAddressTopUp => {
                    accounts.asset_lock_shielded_address_topup.as_ref()
                }
                AssetLockFundingType::IdentityTopUp => None,
            };
            account.unwrap().all_addresses()[0].script_pubkey()
        };
        let transaction = Transaction {
            version: 3,
            lock_time: nonce,
            input: vec![],
            output: vec![],
            special_transaction_payload: Some(TransactionPayload::AssetLockPayloadType(
                AssetLockPayload::new(vec![TxOut {
                    value: 1_000_000,
                    script_pubkey,
                }]),
            )),
        };
        let record = TransactionRecord::new(
            transaction.clone(),
            account_type,
            TransactionContext::InChainLockedBlock(BlockInfo::new(
                1_234,
                BlockHash::from_slice(&[7; 32]).unwrap(),
                1_650_000_000,
            )),
            TransactionType::AssetLock,
            TransactionDirection::Internal,
            vec![],
            vec![],
            0,
        );
        let out_point = OutPoint::new(transaction.txid(), 0);
        let found = reconstruct_tracked_asset_locks(
            self.wallet.wallet_manager(),
            &self.wallet.wallet_id(),
            &[&record],
        )
        .await;
        assert_eq!(
            found.asset_locks[&out_point].status, RecoveredFromChain,
            "precondition: the scan cannot tell whether Platform used the lock"
        );
        out_point
    }

    async fn platform_proves(&mut self, out_point: OutPoint, state: StoredAssetLockInfo) {
        self.sdk
            .mock()
            .expect_fetch(out_point, Some(state))
            .await
            .unwrap();
    }

    async fn times_asked(&mut self, out_point: OutPoint) -> usize {
        let request: GetAssetLockOutpointInfoRequest =
            out_point.query(&self.sdk.query_settings()).unwrap();
        self.sdk.mock().request_count(&request).await
    }

    async fn pass(&self, now: u64) {
        self.manager
            .pending_operations_resume()
            .settle_at(now)
            .await;
    }

    async fn status(&self, out_point: OutPoint) -> AssetLockStatus {
        let wallets = self.wallet.wallet_manager().read().await;
        wallets.info(&self.wallet.wallet_id()).tracked_asset_locks[&out_point]
            .status
            .clone()
    }

    async fn edit(&self, out_point: OutPoint, edit: impl FnOnce(&mut TrackedAssetLock)) {
        let mut wallets = self.wallet.wallet_manager().write().await;
        edit(
            wallets
                .info_mut(&self.wallet.wallet_id())
                .tracked_asset_locks
                .get_mut(&out_point)
                .unwrap(),
        );
    }

    /// A discovery scan finds `identity` at `slot`, and the store refuses it if `refusal` says so.
    async fn discover(
        &self,
        identity: &Identity,
        slot: u32,
        refusal: Option<PersistenceErrorKind>,
    ) {
        self.persister.refuse_stores(refusal);
        let (wallet_id, writer) = (self.wallet.wallet_id(), self.wallet.persister());
        let mut wallets = self.wallet.wallet_manager().write().await;
        let stored = wallets
            .info_mut(&wallet_id)
            .discover(identity, slot, wallet_id, writer);
        assert_eq!(stored.err().and_then(|error| error.kind()), refusal);
        self.persister.refuse_stores(None);
    }

    /// The statuses the store committed for the lock, in order.
    fn committed(&self, out_point: OutPoint) -> Vec<AssetLockStatus> {
        self.persister
            .committed(&self.wallet.wallet_id())
            .iter()
            .filter_map(|changes| changes.asset_locks.as_ref())
            .filter_map(|locks| locks.asset_locks.get(&out_point))
            .map(|lock| lock.status.clone())
            .collect()
    }
}

#[tokio::test]
async fn should_settle_every_lock_a_restore_found_with_one_read_each() {
    let mut restored = Restored::wallet().await;
    let mut locks = Vec::new();
    for (funding_type, state, settled) in [
        (AssetLockAddressTopUp, FullyConsumed, Consumed),
        (AssetLockAddressTopUp, NotPresent, ChainLocked),
        (AssetLockAddressTopUp, partly_used(), ChainLocked),
        (AssetLockShieldedAddressTopUp, FullyConsumed, Consumed),
        (AssetLockShieldedAddressTopUp, partly_used(), ChainLocked),
        (IdentityTopUpNotBound, FullyConsumed, Consumed),
        (IdentityInvitation, NotPresent, ChainLocked),
    ] {
        let out_point = restored.scan_finds(funding_type, locks.len() as u32).await;
        restored.platform_proves(out_point, state).await;
        locks.push((out_point, settled));
    }

    restored.pass(START).await;

    for (out_point, settled) in &locks {
        assert_eq!(restored.status(*out_point).await, *settled);
        assert_eq!(
            restored.committed(*out_point),
            std::slice::from_ref(settled)
        );
    }

    // Settled for good: no later pass asks again, a loaded wallet included.
    restored
        .manager
        .pending_operations_resume()
        .recovered_locks()
        .start_over();
    restored.pass(START + LATER).await;
    for (out_point, _) in locks {
        assert_eq!(restored.times_asked(out_point).await, 1);
    }
}

#[tokio::test]
async fn should_leave_a_lock_as_it_is_and_stop_asking_when_nothing_answers() {
    let mut restored = Restored::wallet().await;
    let out_point = restored.scan_finds(AssetLockAddressTopUp, 0).await;

    restored.pass(START).await;
    restored.pass(START + 1).await;
    assert_eq!(restored.times_asked(out_point).await, 1, "it waits first");

    for pass in 1..50 {
        restored.pass(START + pass * LATER).await;
    }

    assert_eq!(
        restored.times_asked(out_point).await,
        MAX_UNANSWERED_READS as usize
    );
    assert_eq!(restored.status(out_point).await, RecoveredFromChain);
    assert!(restored.committed(out_point).is_empty());

    // The next launch loads the wallet and asks again.
    restored.platform_proves(out_point, FullyConsumed).await;
    restored
        .manager
        .pending_operations_resume()
        .recovered_locks()
        .start_over();
    restored.pass(START + 50 * LATER).await;
    assert_eq!(restored.status(out_point).await, Consumed);
}

#[tokio::test]
async fn should_settle_the_others_when_one_lock_cannot_be_read() {
    let mut restored = Restored::wallet().await;
    let mut locks = Vec::new();
    for nonce in 0..3 {
        locks.push(restored.scan_finds(AssetLockAddressTopUp, nonce).await);
    }
    // The first the wallet lists.
    locks.sort();
    for used in &locks[1..] {
        restored.platform_proves(*used, FullyConsumed).await;
    }

    restored.pass(START).await;
    restored.pass(START + LATER).await;

    assert_eq!(restored.status(locks[0]).await, RecoveredFromChain);
    for used in &locks[1..] {
        assert_eq!(restored.status(*used).await, Consumed);
    }
}

#[tokio::test]
async fn should_settle_the_others_when_a_lock_is_gone_before_its_answer_arrives() {
    for swept in [true, false] {
        let mut restored = Restored::wallet().await;
        let mut locks = Vec::new();
        for nonce in 0..2 {
            locks.push(restored.scan_finds(AssetLockAddressTopUp, nonce).await);
        }
        locks.sort();
        restored.platform_proves(locks[0], NotPresent).await;
        restored.platform_proves(locks[1], FullyConsumed).await;

        // No read is answered while the mock is held.
        let mut sdk = restored.sdk.clone();
        let answers = sdk.mock();
        tokio::join!(restored.pass(START), async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if swept {
                let mut wallets = restored.wallet.wallet_manager().write().await;
                wallets
                    .info_mut(&restored.wallet.wallet_id())
                    .tracked_asset_locks
                    .remove(&locks[0]);
            } else {
                restored.edit(locks[0], |lock| lock.status = Consumed).await;
            }
            assert_eq!(restored.status(locks[1]).await, RecoveredFromChain);
            drop(answers);
        });

        assert_eq!(restored.status(locks[1]).await, Consumed, "swept: {swept}");
    }
}

#[tokio::test(start_paused = true)]
async fn should_wait_from_when_a_slow_read_failed() {
    let (sdk, _node) = test_sdks::cold_sdk_without_answers();
    let restored = Restored::wallet_on(sdk).await;
    restored.scan_finds(AssetLockAddressTopUp, 0).await;

    let began = tokio::time::Instant::now();
    restored.pass(START).await;
    let took = began.elapsed().as_secs();
    assert!(took >= 1, "precondition: the read is slow");

    let wait = ResumePolicy::DEFAULT.check_delay(0);
    let reads = restored
        .manager
        .pending_operations_resume()
        .recovered_locks();
    assert!(!reads.is_due(START + wait));
    assert!(reads.is_due(START + took + wait));
}

#[tokio::test]
async fn should_read_a_long_list_of_locks_over_several_passes() {
    let mut restored = Restored::wallet().await;
    let mut locks = Vec::new();
    for nonce in 0..=READS_PER_PASS as u32 {
        let out_point = restored.scan_finds(AssetLockAddressTopUp, nonce).await;
        restored.platform_proves(out_point, FullyConsumed).await;
        locks.push(out_point);
    }
    locks.sort();

    restored.pass(START).await;
    assert_eq!(restored.status(locks[READS_PER_PASS - 1]).await, Consumed);
    assert_eq!(
        restored.status(locks[READS_PER_PASS]).await,
        RecoveredFromChain
    );

    restored.pass(START).await;
    assert_eq!(restored.status(locks[READS_PER_PASS]).await, Consumed);
}

#[tokio::test]
async fn should_settle_a_registration_lock_once_the_wallet_holds_its_identity() {
    let mut restored = Restored::wallet().await;
    let out_point = restored.scan_finds(IdentityRegistration, 0).await;
    restored.platform_proves(out_point, FullyConsumed).await;

    restored.pass(START).await;
    assert_eq!(restored.status(out_point).await, RecoveredFromChain);
    assert_eq!(restored.times_asked(out_point).await, 0);

    // A discovery scan finds it, at the slot it was registered at.
    let identity_id = ChainAssetLockProof {
        core_chain_locked_height: 1,
        out_point,
    }
    .create_identifier();
    let keys = classical_new_identity_keys(&[7; 64], Network::Testnet, 4, 1).unwrap();
    let keys = keys.into_iter().map(|key| (key.key.id(), key.key));
    let identity = fixtures::identity(identity_id, keys.collect());

    // While the store refused it, the lock is still a way to store it.
    restored
        .discover(&identity, 4, Some(PersistenceErrorKind::Fatal))
        .await;
    restored.pass(START).await;
    assert_eq!(restored.status(out_point).await, RecoveredFromChain);

    restored.discover(&identity, 4, None).await;
    restored.pass(START).await;
    assert_eq!(restored.status(out_point).await, Consumed);
}

type Edit = Box<dyn FnOnce(&mut TrackedAssetLock)>;

#[tokio::test]
async fn should_ask_only_about_locks_whose_outpoint_settles_them() {
    let recipients =
        PlatformAddressRecipients::new([(PlatformAddress::P2pkh([9; 20]), None)].into()).unwrap();
    let edits: [(&str, Edit); 6] = [
        ("built", Box::new(|lock| lock.status = Built)),
        ("broadcast", Box::new(|lock| lock.status = Broadcast)),
        ("chain-locked", Box::new(|lock| lock.status = ChainLocked)),
        ("without its proof", Box::new(|lock| lock.proof = None)),
        (
            "a wallet drain's",
            Box::new(|lock| lock.operation_id = Some([7; 16])),
        ),
        (
            "a payment to others",
            Box::new(|lock| lock.platform_address_recipients = Some(recipients)),
        ),
    ];
    for (name, edit) in edits {
        let mut restored = Restored::wallet().await;
        let out_point = restored.scan_finds(AssetLockAddressTopUp, 0).await;
        restored.platform_proves(out_point, FullyConsumed).await;
        restored.edit(out_point, edit).await;
        let before = restored.status(out_point).await;

        restored.pass(START).await;

        assert_eq!(restored.status(out_point).await, before, "{name}");
        assert_eq!(restored.times_asked(out_point).await, 0, "{name}");
    }
}

#[tokio::test]
async fn should_end_a_pass_that_waits_for_a_silent_node_when_a_drain_begins() {
    let (sdk, _node) = test_sdks::cold_sdk_without_answers();
    let restored = Restored::wallet_on(sdk).await;
    let out_point = restored.scan_finds(AssetLockAddressTopUp, 0).await;
    let resume = restored.manager.pending_operations_resume();

    let began = Instant::now();
    let ((), drained) = tokio::join!(resume.settle_at(START), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(resume.is_settling(), "precondition: the read is waiting");
        resume.quiesce_held().await.is_some()
    });

    assert!(drained);
    assert!(began.elapsed() < Duration::from_secs(5));
    assert_eq!(restored.status(out_point).await, RecoveredFromChain);
}

#[test]
fn should_give_up_after_about_twenty_five_minutes_without_an_answer() {
    let reads = RecoveredLockReads::default();
    let out_point = OutPoint::new(Txid::from([1; 32]), 0);
    let mut now = START;
    let mut asked = 0;
    while reads.pace().in_a_row < MAX_UNANSWERED_READS {
        if reads.is_due(now) {
            reads.unanswered(out_point, &ResumePolicy::DEFAULT, now);
            asked += 1;
        } else {
            now += 1;
        }
    }
    assert_eq!(asked, 8);
    assert_eq!((now - START) / 60, 25);
    assert!(!reads.is_due(u64::MAX));
}
