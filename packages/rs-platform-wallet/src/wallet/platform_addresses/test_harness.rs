//! Shared unit-test helpers for `wallet::platform_addresses::*`.
//!
//! Deliberately avoids touching `.provider.*` or `self.persister.*` so the
//! source-scanning lock-order and registration-check tests stay unchanged.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use dash_sdk::platform::address_sync::AddressFunds;
use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dash_sdk::SdkBuilder;
use dashcore::crypto::ecdsa::{EcdsaPublicKey, EcdsaSignature};
use dpp::address_funds::PlatformAddress;
use dpp::identity::KeyType;
use dpp::version::feature_initial_protocol_versions::POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION;
use dpp::version::PlatformVersion;
use key_wallet::bip32::{ChildIndex, ChildNumber, DerivationPath, ExtendedPubKey};
use key_wallet::managed_account::address_pool::{
    AddressInfo as PoolAddressInfo, AddressPool, AddressPoolType,
};
use key_wallet::mnemonic::Mnemonic;
use key_wallet::signer::{ExtendedPubKeySigner, Signer as CoreSigner, SignerMethod};
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::{Network, PlatformP2PKHAddress};
use key_wallet_manager::WalletManager;
use tokio::sync::{Notify, RwLock};
use zeroize::Zeroizing;

use crate::broadcaster::SpvBroadcaster;
use crate::changeset::PlatformWalletPersistence;
use crate::events::{PlatformEventHandler, PlatformEventManager};
use crate::spv::SpvRuntime;
use crate::test_support::doubles::{mock_testnet_sdk, NoopEventHandler, StubPlatformSigner};
use crate::test_support::{
    cold_mock_sdk_on_network_at, platform_address_wallet_in, test_platform_wallet_manager_with,
    P2pqkhStoringTestPersister,
};
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_addresses::{
    P2pqkhAddressBook, P2pqkhAddressBranch, DEFAULT_P2PQKH_KEY_TYPE,
};
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::wallet::{PlatformAddressWallet, PlatformWallet};
use crate::{PlatformWalletError, PlatformWalletManager};

/// `key-wallet`'s `derivation_hardened` test mnemonic.
pub(super) const MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

pub(super) fn test_seed() -> Zeroizing<[u8; 64]> {
    static SEED: OnceLock<[u8; 64]> = OnceLock::new();
    let bytes = *SEED.get_or_init(|| {
        *Mnemonic::from_phrase(MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("")
    });
    Zeroizing::new(bytes)
}

pub(super) fn p2pkh_raw(byte: u8) -> PlatformP2PKHAddress {
    PlatformP2PKHAddress::new([byte; 20])
}

pub(super) fn p2pkh(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pkh([byte; 20])
}

/// P2PKH address whose leading byte is `first_byte` (determines `Ord` ordering in `BTreeMap`).
pub(super) fn p2pkh_lead(first_byte: u8) -> PlatformAddress {
    let mut bytes = [0u8; 20];
    bytes[0] = first_byte;
    PlatformAddress::P2pkh(bytes)
}

pub(super) fn p2pqkh(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pqkh([byte; 32])
}

pub(super) fn funds(balance: u64, nonce: u32) -> AddressFunds {
    funds_at(balance, nonce, 0)
}

pub(super) fn funds_at(balance: u64, nonce: u32, as_of_height: u64) -> AddressFunds {
    AddressFunds {
        balance,
        nonce,
        as_of_height,
    }
}

pub(super) fn addr_info(address: PlatformAddress, nonce: u32, balance: u64) -> AddressInfo {
    AddressInfo {
        address,
        nonce,
        balance,
    }
}

pub(super) fn single_info(address: PlatformAddress, balance: u64, nonce: u32) -> AddressInfos {
    [(address, Some(addr_info(address, nonce, balance)))]
        .into_iter()
        .collect()
}

pub(super) fn ml_dsa_65_map(
    addresses: impl IntoIterator<Item = PlatformAddress>,
) -> BTreeMap<PlatformAddress, KeyType> {
    addresses
        .into_iter()
        .map(|a| (a, KeyType::ML_DSA_65))
        .collect()
}

pub(super) fn p2pqkh_book(count: usize) -> P2pqkhAddressBook {
    let branch = P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE);
    let mut book = P2pqkhAddressBook::default();
    let derived = book
        .derive_missing(&test_seed(), Network::Testnet, &[branch])
        .expect("derives");
    for (slot, hash) in derived.into_iter().take(count) {
        book.insert_derived(slot, hash).expect("insert");
    }
    book
}

/// Unbound `PlatformAddressWallet` over a mock testnet SDK for short-circuit / getter tests.
pub(super) fn build_short_circuit_wallet() -> PlatformAddressWallet {
    let sdk = Arc::new(mock_testnet_sdk());
    let wm = Arc::new(RwLock::new(WalletManager::new(sdk.network)));
    platform_address_wallet_in(sdk, wm, [0u8; 32])
}

/// Unbound `PlatformAddressWallet` wired to a custom persister.
pub(super) fn build_unbound_wallet(
    wallet_id: WalletId,
    persistence: Arc<dyn PlatformWalletPersistence>,
) -> (
    PlatformAddressWallet,
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
) {
    let sdk = Arc::new(mock_testnet_sdk());
    let wallet_manager = Arc::new(RwLock::new(WalletManager::new(sdk.network)));
    let persister = WalletPersister::new(wallet_id, persistence);
    let event_manager = Arc::new(PlatformEventManager::new(Vec::new()));
    let spv = Arc::new(SpvRuntime::new(Arc::clone(&wallet_manager), event_manager));
    let asset_locks = Arc::new(AssetLockManager::new(
        Arc::clone(&sdk),
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(SpvBroadcaster::new(spv)),
        persister.clone(),
    ));
    let wallet = PlatformAddressWallet::new_unbound(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        asset_locks,
        persister,
    );
    (wallet, wallet_manager)
}

/// Register the [`MNEMONIC`] testnet wallet with a manager backed by `sdk` and `persister`.
pub(super) async fn register_mnemonic_wallet<P: PlatformWalletPersistence + 'static>(
    sdk: dash_sdk::Sdk,
    persister: Arc<P>,
) -> (Arc<PlatformWalletManager<P>>, Arc<PlatformWallet>) {
    let eh: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let mgr = Arc::new(PlatformWalletManager::new(Arc::new(sdk), persister, eh));
    let opts = WalletAccountCreationOptions::Default;
    let w = mgr
        .create_wallet_from_seed_bytes(Network::Testnet, &test_seed(), opts, Some(0))
        .await
        .expect("register test wallet");
    (mgr, w)
}

/// DIP-17 base derivation path for platform payment account `account`.
pub(super) fn platform_account_path(account: u32) -> DerivationPath {
    let h = |i| ChildNumber::Hardened(ChildIndex::new(i).expect("valid index"));
    DerivationPath::from(vec![h(9), h(1), h(17), h(0), h(account)])
}

pub(super) fn empty_platform_pool(account: u32) -> AddressPool {
    AddressPool::new_without_generation(
        platform_account_path(account),
        AddressPoolType::Absent,
        20,
        Network::Testnet,
    )
}

pub(super) fn pool_entry_for(account: u32, byte: u8, index: u32) -> PoolAddressInfo {
    let address = PlatformP2PKHAddress::new([byte; 20]).to_address(Network::Testnet);
    PoolAddressInfo::new_from_script_pubkey_p2pkh(
        address.script_pubkey(),
        index,
        platform_account_path(account),
        Network::Testnet,
    )
    .expect("known testnet P2PKH script")
}

pub(super) fn wallet_manager_with_empty_wallet() -> (WalletManager<PlatformWalletInfo>, WalletId) {
    let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
    let wid = wm
        .create_wallet_with_random_mnemonic(WalletAccountCreationOptions::None)
        .expect("create wallet");
    (wm, wid)
}

pub(super) fn assert_addr_op_err<T: std::fmt::Debug>(
    res: Result<T, PlatformWalletError>,
    needle: &str,
) {
    assert!(
        matches!(&res, Err(PlatformWalletError::AddressOperation(m)) if m.contains(needle)),
        "expected AddressOperation containing {needle:?}, got {res:?}"
    );
}

pub(super) fn null_platform_signer() -> StubPlatformSigner {
    StubPlatformSigner::failing("signer must not be called").with_filter(|_| false)
}

pub(super) fn p2pqkh_only_signer() -> StubPlatformSigner {
    StubPlatformSigner::failing("selection signs nothing").with_filter(PlatformAddress::is_p2pqkh)
}

/// Platform address wallet handle on `sdk` holding the `P2pqkh` addresses derived at registration.
pub(super) async fn wallet_on_with_p2pqkh(
    sdk: impl FnOnce(&[PlatformAddress]) -> dash_sdk::Sdk,
) -> (PlatformAddressWallet, Vec<PlatformAddress>) {
    let (mgr, wid) = test_platform_wallet_manager_with(Arc::new(P2pqkhStoringTestPersister)).await;
    let w = mgr.get_wallet(&wid).await.expect("wallet handle");
    let held = w.platform().p2pqkh_book().clone();
    let addrs: Vec<_> = held.records().map(|r| r.address()).collect();
    assert!(!addrs.is_empty(), "derived at registration");
    let p = platform_address_wallet_in(Arc::new(sdk(&addrs)), Arc::clone(w.wallet_manager()), wid);
    p.hold_p2pqkh_addresses(&held);
    (p, addrs)
}

/// Register a `fetch_many` mock expectation funding `addresses[0]` with `balance` and the rest absent.
pub(super) fn answer_funding_first(
    sdk: &mut dash_sdk::Sdk,
    addresses: &[PlatformAddress],
    balance: u64,
) {
    let answer: AddressInfos = addresses
        .iter()
        .enumerate()
        .map(|(i, &a)| (a, (i == 0).then(|| addr_info(a, 0, balance))))
        .collect();
    let keys: BTreeSet<_> = addresses.iter().copied().collect();
    futures::executor::block_on(async {
        sdk.mock()
            .expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(keys, Some(answer))
            .await
            .expect("fetch_many expectation");
    });
}

/// Three `(label, sdk, explicit_version)` cases where `P2pqkh` addresses are below activation:
/// network at 15, explicit 15 on network 16, and SDK pinned at 15 on network 16.
pub(super) fn cold_sdks_below_p2pqkh_activation() -> [(
    &'static str,
    dash_sdk::Sdk,
    Option<&'static PlatformVersion>,
); 3] {
    let since = POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION;
    let older = PlatformVersion::get(since - 1).expect("older version");
    let pinned = SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(older)
        .build()
        .expect("mock sdk");
    pinned.mock_verified_protocol_version(since).expect("ver");
    [
        ("network 15", cold_mock_sdk_on_network_at(15), None),
        (
            "explicit 15 on network 16",
            cold_mock_sdk_on_network_at(16),
            Some(older),
        ),
        ("pinned 15 on network 16", pinned, None),
    ]
}

/// No-op `ExtendedPubKeySigner` for pre-signing rejection tests in `fund_from_asset_lock`.
#[derive(Debug)]
pub(super) struct NullAssetLockSigner;

#[async_trait]
impl CoreSigner for NullAssetLockSigner {
    type Error = String;
    fn supported_methods(&self) -> &[SignerMethod] {
        &[]
    }
    async fn sign_ecdsa(
        &self,
        _: &DerivationPath,
        _: [u8; 32],
    ) -> Result<(EcdsaSignature, EcdsaPublicKey), Self::Error> {
        unreachable!("NullAssetLockSigner must not be invoked")
    }
    async fn public_key(&self, _: &DerivationPath) -> Result<EcdsaPublicKey, Self::Error> {
        unreachable!("NullAssetLockSigner must not be invoked")
    }
}

#[async_trait]
impl ExtendedPubKeySigner for NullAssetLockSigner {
    async fn extended_public_key(&self, _: &DerivationPath) -> Result<ExtendedPubKey, Self::Error> {
        unreachable!("NullAssetLockSigner must not be invoked")
    }
}
