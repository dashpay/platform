//! A wallet whose top-up addresses were all used up, because its top-ups were never matched to
//! their account, can fund the next one after a load.

use crate::test_support::prelude::*;

use dashcore::blockdata::transaction::special_transaction::asset_lock::AssetLockPayload;
use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
use dashcore::{OutPoint, ScriptBuf, Transaction, TxOut};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::wallet::ManagedWalletInfo;
use key_wallet::{Seed, Wallet};

use crate::changeset::{ClientWalletStartState, IdentityManagerStartState};
use crate::test_support::NoopTestEventHandler;
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};

const REGISTRATION_INDEX: ChildIndex = ChildIndex::new_const(3);
const TOP_UP: AccountType = AccountType::IdentityTopUp {
    registration_index: REGISTRATION_INDEX,
};

struct ToppedUpWalletPersister {
    wallet: Wallet,
    managed: ManagedWalletInfo,
    locks: BTreeMap<OutPoint, TrackedAssetLock>,
}

impl PlatformWalletPersistence for ToppedUpWalletPersister {
    noop_persistence!(store, flush);

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState {
            wallets: BTreeMap::from([(
                self.wallet.compute_wallet_id(),
                ClientWalletStartState {
                    wallet: self.wallet.clone(),
                    wallet_info: self.managed.clone(),
                    identity_manager: IdentityManagerStartState::default(),
                    unused_asset_locks: BTreeMap::from([(0, self.locks.clone())]),
                    unconfirmed_outgoing_txs: Vec::new(),
                    dashpay_backfill: Default::default(),
                    funding_issuance_floors: Default::default(),
                },
            )]),
            ..Default::default()
        })
    }
}

fn top_up_lock(credit: ScriptBuf, status: AssetLockStatus) -> TrackedAssetLock {
    let transaction = Transaction {
        version: 3,
        lock_time: 0,
        input: Vec::new(),
        output: Vec::new(),
        special_transaction_payload: Some(TransactionPayload::AssetLockPayloadType(
            AssetLockPayload::new(vec![TxOut {
                value: 100_000,
                script_pubkey: credit,
            }]),
        )),
    };
    TrackedAssetLock {
        operation_id: None,
        out_point: OutPoint::new(transaction.txid(), 0),
        transaction,
        account_index: 0,
        funding_type: AssetLockFundingType::IdentityTopUp,
        identity_index: REGISTRATION_INDEX.get(),
        amount: 100_000,
        status,
        proof: None,
        shielded_recipient: None,
        identity_recipient: None,
        minimum_recipient_credits: None,
        platform_address_recipients: None,
    }
}

/// Loads a wallet whose every top-up address is used by a lock at `status`, and returns the
/// address index its next top-up would be funded from.
async fn next_top_up_index_after_load(status: AssetLockStatus) -> Option<u32> {
    let mut wallet = Wallet::from_seed(
        Seed::new([5; 64]),
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .unwrap();
    wallet.add_account(TOP_UP, None).unwrap();
    let mut managed = ManagedWalletInfo::from_wallet(&wallet, 0);
    let mut locks = BTreeMap::new();
    let account = managed
        .accounts
        .identity_topup
        .get_mut(&REGISTRATION_INDEX)
        .unwrap();
    while let Ok(address) = account.next_address(None) {
        account.mark_address_used(&address);
        let lock = top_up_lock(address.script_pubkey(), status.clone());
        locks.insert(lock.out_point, lock);
    }
    assert_eq!(locks.len(), 5, "the account starts with five addresses");

    let wallet_id = wallet.compute_wallet_id();
    let manager = PlatformWalletManager::new(
        fixtures::mock_sdk(),
        Arc::new(ToppedUpWalletPersister {
            wallet,
            managed,
            locks,
        }),
        Arc::new(NoopTestEventHandler),
    );
    manager.load_from_persistor().await.unwrap();

    let mut wm = manager.wallet_manager.write().await;
    let account = wm
        .info_mut(&wallet_id)
        .core_wallet
        .accounts
        .identity_topup
        .get_mut(&REGISTRATION_INDEX)
        .unwrap();
    let address = account.next_address(None).ok()?;
    let index = account.managed_account_type().address_pools()[0].address_index(&address);
    index
}

#[tokio::test]
async fn should_offer_a_new_top_up_address_after_loading_a_wallet_that_used_up_the_first_ones() {
    for status in [
        AssetLockStatus::InstantSendLocked,
        AssetLockStatus::ChainLocked,
        AssetLockStatus::Consumed,
        AssetLockStatus::RecoveredFromChain,
        AssetLockStatus::DrainCompleted,
        AssetLockStatus::Refunded,
    ] {
        assert_eq!(
            next_top_up_index_after_load(status.clone()).await,
            Some(5),
            "{status:?}"
        );
    }
}

/// Past addresses no accepted lock paid, a restore from the phrase would not find the next lock.
#[tokio::test]
async fn should_not_offer_an_address_past_locks_that_may_never_have_been_accepted() {
    for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
        assert_eq!(
            next_top_up_index_after_load(status.clone()).await,
            None,
            "{status:?}"
        );
    }
}
