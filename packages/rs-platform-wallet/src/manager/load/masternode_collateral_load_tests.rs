//! A load locks the collateral of the masternodes the manager already
//! knows, including one whose registration the wallet never processed.

use crate::test_support::prelude::*;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};

use dashcore::{BlockHash, OutPoint, Transaction};
use key_wallet::{
    test_utils::TestWalletContext,
    wallet::{managed_wallet_info::transaction_building::AccountTypePreference, ManagedWalletInfo},
    Wallet,
};

use crate::{
    changeset::{ClientWalletStartState, IdentityManagerStartState},
    masternode::{RegistrationDetails, TrackedMasternode, TrackedMasternodeSnapshot},
    test_support::{NoopTestEventHandler, MASTERNODE_COLLATERAL_DUFFS},
};

const SPARE: u64 = 500_000_000;

/// Hands back one wallet and one tracked masternode, and records the
/// outpoint locks it is asked to store.
struct TrackedCollateralPersister {
    wallet: Wallet,
    managed: ManagedWalletInfo,
    tracked: TrackedMasternode,
    /// Fails every read of the tracked masternode while set.
    tracked_unreadable: AtomicBool,
    stored_locks: Mutex<Vec<(WalletId, BTreeMap<OutPoint, bool>)>>,
}

impl PlatformWalletPersistence for TrackedCollateralPersister {
    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if let Some(core) = changeset.core {
            if !core.outpoint_locks.is_empty() {
                self.stored_locks
                    .lock()
                    .unwrap()
                    .push((wallet_id, core.outpoint_locks));
            }
        }
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        let mut wallets = BTreeMap::new();
        wallets.insert(
            self.wallet.compute_wallet_id(),
            ClientWalletStartState {
                wallet: self.wallet.clone(),
                wallet_info: self.managed.clone(),
                identity_manager: IdentityManagerStartState::default(),
                unused_asset_locks: BTreeMap::new(),
                unconfirmed_outgoing_txs: Vec::new(),
                dashpay_backfill: Default::default(),
                funding_issuance_floors: Default::default(),
            },
        );
        Ok(ClientStartState {
            wallets,
            ..Default::default()
        })
    }

    fn load_tracked_masternodes(
        &self,
        _network: Network,
    ) -> Result<Vec<TrackedMasternode>, PersistenceError> {
        if self.tracked_unreadable.load(Ordering::SeqCst) {
            return Err(PersistenceError::backend("tracked read rejected"));
        }
        Ok(vec![self.tracked.clone()])
    }
}

#[tokio::test]
async fn should_lock_a_tracked_masternodes_collateral_on_load() {
    collateral_is_locked_by_the_load(false).await;
}

/// The second load finds the wallet registered and skips it, and is the one that reads the tracked
/// masternode.
#[tokio::test]
async fn should_lock_the_collateral_in_a_wallet_an_earlier_load_registered() {
    collateral_is_locked_by_the_load(true).await;
}

async fn collateral_is_locked_by_the_load(first_read_fails: bool) {
    let mut ctx = TestWalletContext::new_random();
    let funding = Transaction::dummy(
        &ctx.receive_address,
        0..1,
        &[MASTERNODE_COLLATERAL_DUFFS, SPARE],
    );
    ctx.check_transaction(
        &funding,
        TransactionContext::InChainLockedBlock(BlockInfo::new(
            1,
            BlockHash::all_zeros(),
            1_700_000_000,
        )),
    )
    .await;
    let collateral = OutPoint::new(funding.txid(), 0);
    let wallet_id = ctx.wallet.compute_wallet_id();
    let tracked = TrackedMasternode {
        pro_tx_hash: [0x42; 32],
        label: None,
        added_at: 0,
        snapshot: TrackedMasternodeSnapshot {
            registration: Some(RegistrationDetails {
                height: 2,
                collateral: (collateral.txid.to_byte_array(), collateral.vout),
                owner_key_hash: [0x01; 20],
                voting_key_hash: [0x02; 20],
                operator_public_key: [0x03; 48],
                payout_script: Vec::new(),
                service_address: None,
                is_evonode: false,
                platform_node_id: None,
                platform_http_port: None,
            }),
            ..Default::default()
        },
    };

    let sdk = fixtures::mock_sdk();
    let persister = Arc::new(TrackedCollateralPersister {
        wallet: ctx.wallet,
        managed: ctx.managed_wallet,
        tracked,
        tracked_unreadable: AtomicBool::new(first_read_fails),
        stored_locks: Mutex::new(Vec::new()),
    });
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&persister),
        Arc::new(NoopTestEventHandler) as _,
    ));
    manager.load_from_persistor().await.unwrap();

    let wallet = manager.registered_wallet(&wallet_id).await;
    if first_read_fails {
        assert_eq!(wallet.locked_outpoints().await.unwrap(), vec![]);
        persister.tracked_unreadable.store(false, Ordering::SeqCst);
        manager.load_from_persistor().await.unwrap();
    }
    assert_eq!(wallet.locked_outpoints().await.unwrap(), vec![collateral]);
    assert_eq!(wallet.balance().locked(), MASTERNODE_COLLATERAL_DUFFS);
    assert_eq!(
        wallet
            .core()
            .pooled_spendable_balance(&[AccountTypePreference::BIP44][..], 0)
            .await
            .unwrap(),
        SPARE
    );
    assert_eq!(
        *persister.stored_locks.lock().unwrap(),
        vec![(wallet_id, BTreeMap::from([(collateral, true)]))]
    );
}
