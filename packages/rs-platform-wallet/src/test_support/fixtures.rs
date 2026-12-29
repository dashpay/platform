use super::{funded_wallet_manager, WalletSigner};
use crate::changeset::{PersistenceError, PlatformWalletPersistence};
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::{ContactRequest, ManagedIdentity};
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::BlockTime;
use dash_sdk::platform::{types::epoch::EpochQuery, LimitQuery};
use dash_sdk::query_types::ExtendedEpochInfos;
use dashcore::{Address, Network, Transaction, TxIn, TxOut};
use dpp::block::extended_epoch_info::{v0::ExtendedEpochInfoV0, ExtendedEpochInfo};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::{v0::IdentityV0, Identity, IdentityPublicKey};
use dpp::prelude::Identifier;
use dpp::version::PlatformVersion;
use key_wallet::account::{AccountType, StandardAccountType};
use key_wallet::bip32::ChildIndex;
use key_wallet_manager::WalletManager;
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::sync::RwLock;

pub(crate) const BIP44: AccountType = AccountType::Standard {
    index: ChildIndex::ZERO,
    standard_account_type: StandardAccountType::BIP44Account,
};

pub(crate) async fn funded_bip44() -> (
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    WalletId,
    Arc<WalletGeneration>,
    WalletSigner,
) {
    funded_wallet_manager(StandardAccountType::BIP44Account).await
}

#[track_caller]
pub(crate) fn latest_sdk() -> dash_sdk::Sdk {
    dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap()
}

pub(crate) fn mock_sdk() -> Arc<dash_sdk::Sdk> {
    Arc::new(dash_sdk::Sdk::new_mock())
}

pub(crate) fn writer<P: PlatformWalletPersistence + 'static>(
    id: WalletId,
    store: &Arc<P>,
) -> WalletPersister {
    WalletPersister::new(id, store.clone())
}

pub(crate) fn request(
    sender: Identifier,
    recipient: Identifier,
    height: u32,
    timestamp: u64,
) -> ContactRequest {
    ContactRequest::new(sender, recipient, 0, 0, 0, vec![0; 96], height, timestamp)
}

pub(crate) trait FixtureWallets {
    fn info(&self, id: &WalletId) -> &PlatformWalletInfo;
    fn info_mut(&mut self, id: &WalletId) -> &mut PlatformWalletInfo;
}

impl FixtureWallets for WalletManager<PlatformWalletInfo> {
    #[track_caller]
    fn info(&self, id: &WalletId) -> &PlatformWalletInfo {
        self.get_wallet_info(id)
            .unwrap_or_else(|| panic!("missing fixture wallet {id:?}"))
    }

    #[track_caller]
    fn info_mut(&mut self, id: &WalletId) -> &mut PlatformWalletInfo {
        self.get_wallet_info_mut(id)
            .unwrap_or_else(|| panic!("missing fixture wallet {id:?}"))
    }
}

impl PlatformWalletInfo {
    #[track_caller]
    pub(crate) fn add_owner(
        &mut self,
        owner: Identifier,
        wallet: WalletId,
        writer: &WalletPersister,
    ) {
        self.identity_manager
            .add_identity(identity(owner, BTreeMap::new()), 0, wallet, writer)
            .unwrap();
    }

    /// Take `identity` into `wallet` at `slot` and store it, as a load and a discovery scan do.
    #[track_caller]
    pub(crate) fn discover(
        &mut self,
        identity: &Identity,
        slot: u32,
        wallet: WalletId,
        writer: &WalletPersister,
    ) -> Result<(), PersistenceError> {
        self.identity_manager
            .take_into_wallet(identity, slot, wallet)
            .unwrap();
        self.managed_mut(&identity.id())
            .store_fetched_identity_keys(identity, vec![], BlockTime::new(1, 1, 1), writer)
    }

    #[track_caller]
    pub(crate) fn managed(&self, id: &Identifier) -> &ManagedIdentity {
        self.identity_manager
            .managed_identity(id)
            .unwrap_or_else(|| panic!("missing fixture identity {id}"))
    }

    #[track_caller]
    pub(crate) fn managed_mut(&mut self, id: &Identifier) -> &mut ManagedIdentity {
        self.identity_manager
            .managed_identity_mut(id)
            .unwrap_or_else(|| panic!("missing fixture identity {id}"))
    }
}

pub(crate) fn identifier(byte: u8) -> Identifier {
    Identifier::from([byte; 32])
}

pub(crate) fn identity(id: Identifier, public_keys: BTreeMap<u32, IdentityPublicKey>) -> Identity {
    Identity::V0(IdentityV0 {
        id,
        public_keys,
        balance: 0,
        revision: 0,
    })
}

/// A testnet Core address: the one of the secp256k1 generator point.
pub(crate) fn core_address() -> Address {
    let generator = [
        0x02, 0x79, 0xBE, 0x66, 0x7E, 0xF9, 0xDC, 0xBB, 0xAC, 0x55, 0xA0, 0x62, 0x95, 0xCE, 0x87,
        0x0B, 0x07, 0x02, 0x9B, 0xFC, 0xDB, 0x2D, 0xCE, 0x28, 0xD9, 0x59, 0xF2, 0x81, 0x5B, 0x16,
        0xF8, 0x17, 0x98,
    ];
    let public = dashcore::PublicKey::from_slice(&generator).unwrap();
    Address::p2pkh(&public, Network::Testnet)
}

pub(crate) fn transaction(version: u16, input: Vec<TxIn>, output: Vec<TxOut>) -> Transaction {
    Transaction {
        version,
        lock_time: 0,
        input,
        output,
        special_transaction_payload: None,
    }
}

#[cfg(feature = "shielded")]
mod shielded {
    use crate::wallet::shielded::activity::{
        ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection,
    };
    use crate::wallet::shielded::store::{PendingRedrive, ShieldedNote};
    use crate::wallet::shielded::{FileBackedShieldedStore, OrchardKeySet};
    use dashcore::Network;
    use std::path::Path;

    #[track_caller]
    pub(crate) fn open_store(path: impl AsRef<Path>) -> FileBackedShieldedStore {
        FileBackedShieldedStore::open_path(path, 100).unwrap()
    }

    #[track_caller]
    pub(crate) fn orchard_keys(seed: &[u8], account: u32) -> OrchardKeySet {
        OrchardKeySet::from_seed(seed, Network::Testnet, account).unwrap()
    }

    pub(crate) fn redrive(
        activity_id: [u8; 32],
        anchor: [u8; 32],
        nullifiers: Vec<[u8; 32]>,
        st_bytes: Vec<u8>,
    ) -> PendingRedrive {
        PendingRedrive {
            activity_id,
            anchor,
            nullifiers,
            st_bytes,
            attempts: 0,
            identity_nonce_finalized: false,
            identity_user_abandoned: false,
            spend_context: None,
            anchor_height: None,
        }
    }

    pub(crate) fn note(
        cmx: [u8; 32],
        nullifier: [u8; 32],
        value: u64,
        note_data: Vec<u8>,
    ) -> ShieldedNote {
        ShieldedNote {
            position: 0,
            cmx,
            nullifier,
            block_height: 1,
            is_spent: false,
            value,
            note_data,
        }
    }

    pub(crate) fn outgoing(
        id: [u8; 32],
        kind: ShieldedActivityKind,
        amount: u64,
    ) -> ShieldedActivityEntry {
        ShieldedActivityEntry {
            id,
            kind,
            direction: ShieldedDirection::Out,
            amount,
            fee: None,
            counterparty: None,
            memo: None,
            block_height: None,
            status: ShieldedActivityStatus::Pending,
            created_at_ms: 1,
            min_note_position: None,
            note_cmxs: vec![],
            spent_nullifiers: vec![],
        }
    }
}

#[cfg(feature = "shielded")]
pub(crate) use shielded::*;

/// An unpinned mock SDK for testnet that starts at protocol version `started_at`, on a network whose
/// epoch reads answer at `network_at`: `Sdk::refresh_protocol_version` moves it there.
pub(crate) async fn sdk_behind_its_network(started_at: u32, network_at: u32) -> dash_sdk::Sdk {
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_initial_version(PlatformVersion::get(started_at).unwrap())
        .build()
        .unwrap();
    sdk.mock().set_response_protocol_version(network_at);
    answer_epochs_at(&mut sdk, network_at).await;
    sdk
}

/// The network of the mock `sdk` runs the latest protocol version, and the SDK has seen it proved.
pub(crate) async fn network_at_the_latest_protocol_version(sdk: &dash_sdk::Sdk) {
    let latest = PlatformVersion::latest().protocol_version;
    let mut sdk = sdk.clone();
    answer_epochs_at(&mut sdk, latest).await;
    sdk.mock_verified_protocol_version(latest).unwrap();
}

/// The reads of the current epoch answer that it runs protocol version `network_at`.
async fn answer_epochs_at(sdk: &mut dash_sdk::Sdk, network_at: u32) {
    let epoch = ExtendedEpochInfo::from(ExtendedEpochInfoV0 {
        index: 0,
        first_block_time: 0,
        first_block_height: 0,
        first_core_block_height: 0,
        fee_multiplier_permille: 0,
        protocol_version: network_at,
    });
    let mut mock = sdk.mock();
    mock.expect_fetch::<ExtendedEpochInfo, _>(
        LimitQuery {
            query: EpochQuery::genesis(),
            limit: Some(1),
            start_info: None,
        },
        Some(epoch.clone()),
    )
    .await
    .unwrap();
    mock.expect_fetch_many::<_, ExtendedEpochInfo, _, ExtendedEpochInfos>(
        LimitQuery {
            query: EpochQuery::ascending_from(0),
            limit: Some(2),
            start_info: None,
        },
        Some(ExtendedEpochInfos::from_iter([(0, Some(epoch))])),
    )
    .await
    .unwrap();
}
