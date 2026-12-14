//! A load locks the collateral of the masternodes the manager already
//! knows, including one whose registration the wallet never processed.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use dashcore::{BlockHash, OutPoint, Transaction};
use key_wallet::test_utils::TestWalletContext;
use key_wallet::transaction_checking::{BlockInfo, TransactionContext};
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
use key_wallet::wallet::ManagedWalletInfo;
use key_wallet::Wallet;

use crate::changeset::{
    ClientStartState, ClientWalletStartState, IdentityManagerStartState, PersistenceError,
    PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::masternode::{RegistrationDetails, TrackedMasternode, TrackedMasternodeSnapshot};
use crate::test_support::{NoopTestEventHandler, MASTERNODE_COLLATERAL_DUFFS};
use crate::wallet::platform_wallet::WalletId;
use crate::PlatformWalletManager;

const SPARE: u64 = 500_000_000;

/// Hands back one wallet and one tracked masternode, and records the
/// outpoint locks it is asked to store.
struct TrackedCollateralPersister {
    wallet: Wallet,
    managed: ManagedWalletInfo,
    tracked: TrackedMasternode,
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
                    .expect("stored locks")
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
        _network: dashcore::Network,
    ) -> Result<Vec<TrackedMasternode>, PersistenceError> {
        Ok(vec![self.tracked.clone()])
    }
}

/// The user tracks a masternode whose collateral sits in this wallet but
/// whose registration the wallet never processed (funded and signed
/// elsewhere). After a load the collateral is locked: it is out of the
/// spendable balance and out of every send's coin selection, and the
/// lock is stored.
#[tokio::test]
async fn should_lock_a_tracked_masternodes_collateral_on_load() {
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

    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let persister = Arc::new(TrackedCollateralPersister {
        wallet: ctx.wallet,
        managed: ctx.managed_wallet,
        tracked,
        stored_locks: Mutex::new(Vec::new()),
    });
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&persister),
        Arc::new(NoopTestEventHandler) as _,
    ));
    manager
        .load_from_persistor()
        .await
        .expect("the wallet must load");

    let wallet = manager
        .get_wallet(&wallet_id)
        .await
        .expect("the loaded wallet must be registered");
    assert_eq!(
        wallet.locked_outpoints().await.expect("locks"),
        vec![collateral]
    );
    assert_eq!(wallet.balance().locked(), MASTERNODE_COLLATERAL_DUFFS);
    assert_eq!(
        wallet
            .core()
            .pooled_spendable_balance(&[AccountTypePreference::BIP44][..], 0)
            .await
            .expect("pooled balance"),
        SPARE,
        "coin selection sees only the spare coin"
    );
    assert_eq!(
        *persister.stored_locks.lock().expect("stored locks"),
        vec![(wallet_id, BTreeMap::from([(collateral, true)]))],
        "the load stores the lock it made"
    );
}
