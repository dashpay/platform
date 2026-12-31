//! Test-only fixtures shared by the crate's unit tests.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{c_void, CStr};
use std::ops::Deref;
use std::os::raw::c_char;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
use dash_sdk::error::ContextProviderError;
use dash_sdk::platform::{ContextProvider, DocumentQuery};
use dash_sdk::query_types::{AddressInfo, AddressInfos, Documents};
use dpp::address_funds::PlatformAddress;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::{DataContract, TokenConfiguration};
use dpp::document::{Document, DocumentV0, DocumentV0Getters};
use dpp::fee::Credits;
use dpp::identity::v0::IdentityV0;
use dpp::identity::Identity;
use dpp::platform_value::Value;
use dpp::prelude::Identifier;
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dpp::util::strings::convert_to_homograph_safe_chars;
use dpp::version::PlatformVersion;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use platform_wallet::changeset::PersistenceCapabilities;
use platform_wallet::test_support::TEST_PLATFORM_WALLET_MNEMONIC;
use platform_wallet::wallet::platform_addresses::PlatformAddressWallet;
use platform_wallet::{seed_for_mnemonic, PlatformWallet, PlatformWalletManager};
use rs_sdk_ffi::{MnemonicResolverHandle, SignerHandle};

use crate::error::{
    PlatformWalletFFIPaymentDelivery, PlatformWalletFFIResult, PlatformWalletFFIResultCode,
};
use crate::event_handler::{EventExtensionCallbacks, EventHandlerCallbacks, FFIEventHandler};
use crate::handle::{Handle, PLATFORM_WALLET_STORAGE};
use crate::key_exchange_secret_store::{
    dash_sdk_key_exchange_secret_store_create, KeyExchangeSecretStoreHandle,
    KeyExchangeSecretStoreVTable, KEY_EXCHANGE_SECRET_STORE_LOCKED,
};
use crate::persistence::{FFIPersister, PersistenceCallbacks, PersistenceExtensionCallbacks};
use crate::platform_address_p2pqkh_types::P2pqkhAddressEntryFFI;
use crate::runtime::runtime;
use crate::types::FFINetwork;
use crate::wallet_restore_types::{AccountSpecFFI, WalletRestoreEntryFFI};
use crate::xpub_render::platform_wallet_free_string;

/// A manager over a mock SDK with no-op persistence and event callbacks:
/// registrable in the handle storage, never touching the network.
pub(crate) fn mock_manager() -> PlatformWalletManager<FFIPersister> {
    mock_manager_with(noop_persister())
}

/// A persister whose changeset brackets succeed and that stores nothing.
pub(crate) fn noop_persister() -> FFIPersister {
    unsafe extern "C" fn begin(_: *mut std::ffi::c_void, _: *const u8) -> i32 {
        0
    }
    unsafe extern "C" fn end(_: *mut std::ffi::c_void, _: *const u8, _: bool) -> i32 {
        0
    }
    FFIPersister::new(PersistenceCallbacks {
        on_changeset_begin_fn: Some(begin),
        on_changeset_end_fn: Some(end),
        ..Default::default()
    })
}

/// A persister of a host that stores the wallet's `P2pqkh` platform
/// addresses: it wires and declares everything
/// `PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES` needs, takes every
/// write and holds no wallet to restore.
pub(crate) fn p2pqkh_storing_persister() -> FFIPersister {
    p2pqkh_storing_persister_keeping(false)
}

/// [`p2pqkh_storing_persister`] of a host that also keeps shielded viewing
/// keys, so a wallet on it can bind its shielded keys.
#[cfg(feature = "shielded")]
pub(crate) fn p2pqkh_and_viewing_key_storing_persister() -> FFIPersister {
    p2pqkh_storing_persister_keeping(true)
}

fn p2pqkh_storing_persister_keeping(viewing_keys: bool) -> FFIPersister {
    unsafe extern "C" fn begin(_: *mut c_void, _: *const u8) -> i32 {
        0
    }
    unsafe extern "C" fn end(_: *mut c_void, _: *const u8, _: bool) -> i32 {
        0
    }
    unsafe extern "C" fn wallet_metadata(
        _: *mut c_void,
        _: *const u8,
        _: FFINetwork,
        _: *const u8,
        _: u32,
    ) -> i32 {
        0
    }
    unsafe extern "C" fn account_registrations(
        _: *mut c_void,
        _: *const u8,
        _: *const AccountSpecFFI,
        _: usize,
    ) -> i32 {
        0
    }
    unsafe extern "C" fn no_wallets(
        _: *mut c_void,
        entries: *mut *const WalletRestoreEntryFFI,
        count: *mut usize,
    ) -> i32 {
        *entries = std::ptr::null();
        *count = 0;
        0
    }
    unsafe extern "C" fn free_no_wallets(
        _: *mut c_void,
        _: *const WalletRestoreEntryFFI,
        _: usize,
    ) {
    }
    unsafe extern "C" fn persist_addresses(
        _: *mut c_void,
        _: *const u8,
        _: *const P2pqkhAddressEntryFFI,
        _: usize,
    ) -> i32 {
        0
    }
    unsafe extern "C" fn load_addresses(
        _: *mut c_void,
        _: *const u8,
        out_entries: *mut *const P2pqkhAddressEntryFFI,
        out_count: *mut usize,
    ) -> i32 {
        *out_entries = std::ptr::null();
        *out_count = 0;
        0
    }
    unsafe extern "C" fn free_addresses(_: *mut c_void, _: *const P2pqkhAddressEntryFFI, _: usize) {
    }
    #[allow(unused_mut)]
    let mut callbacks = PersistenceCallbacks {
        on_changeset_begin_fn: Some(begin),
        on_changeset_end_fn: Some(end),
        on_persist_wallet_metadata_fn: Some(wallet_metadata),
        on_persist_account_registrations_fn: Some(account_registrations),
        on_load_wallet_list_fn: Some(no_wallets),
        on_load_wallet_list_free_fn: Some(free_no_wallets),
        ..Default::default()
    };
    #[allow(unused_mut)]
    let mut capabilities = PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES
        .union(PersistenceCapabilities::ATOMIC_CHANGESETS);
    #[cfg(feature = "shielded")]
    if viewing_keys {
        unsafe extern "C" fn persist_viewing_keys(
            _: *mut c_void,
            _: *const u8,
            _: *const crate::shielded_persistence::ShieldedViewingKeyFFI,
            _: usize,
        ) -> i32 {
            0
        }
        callbacks.on_persist_shielded_viewing_keys_fn = Some(persist_viewing_keys);
        callbacks.on_load_shielded_viewing_keys_fn = Some(noop_load_viewing_keys);
        callbacks.on_load_shielded_viewing_keys_free_fn = Some(noop_free_viewing_keys);
        capabilities = capabilities.union(PersistenceCapabilities::SHIELDED_VIEWING_KEYS);
    }
    #[cfg(not(feature = "shielded"))]
    let _ = viewing_keys;
    FFIPersister::new_with_persistence_capabilities_and_extensions(
        callbacks,
        capabilities,
        PersistenceExtensionCallbacks {
            persist_p2pqkh_addresses: Some(persist_addresses),
            load_wallet_p2pqkh_addresses: Some(load_addresses),
            load_wallet_p2pqkh_addresses_free: Some(free_addresses),
            ..Default::default()
        },
    )
}

/// [`mock_manager`] over `persister`.
pub(crate) fn mock_manager_with(persister: FFIPersister) -> PlatformWalletManager<FFIPersister> {
    mock_manager_over(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(dashcore::Network::Testnet)
            .build()
            .expect("mock sdk"),
        persister,
    )
}

/// [`mock_manager_with`] over `sdk`. The manager keeps a clone of `sdk`, and
/// clones of a mock SDK share its expectations, so a test that keeps `sdk`
/// can still set the responses the manager's wallets receive.
pub(crate) fn mock_manager_over(
    sdk: dash_sdk::Sdk,
    persister: FFIPersister,
) -> PlatformWalletManager<FFIPersister> {
    let events = FFIEventHandler::new(
        EventHandlerCallbacks {
            context: std::ptr::null_mut(),
            on_wallet_event_fn: None,
            on_error_fn: None,
            on_platform_address_sync_completed_fn: None,
            on_shielded_sync_completed_fn: None,
            on_shielded_sync_progress_fn: None,
            on_shielded_tree_progress_fn: None,
            release_fn: None,
        },
        EventExtensionCallbacks::default(),
    );
    let _runtime_guard = runtime().enter();
    PlatformWalletManager::new(Arc::new(sdk), Arc::new(persister), Arc::new(events))
}

/// A host signer that signs nothing: every signature request completes
/// with an error and `can_sign_with` answers `false`. For tests whose call
/// must stop before anything is signed but still holds a real signer
/// handle. Destroy it with `rs_sdk_ffi::dash_sdk_signer_destroy`.
pub(crate) fn refusing_signer() -> *mut rs_sdk_ffi::SignerHandle {
    unsafe extern "C" fn sign(
        _signer: *const std::ffi::c_void,
        _pubkey: *const u8,
        _pubkey_len: usize,
        _key_type: u8,
        _data: *const u8,
        _data_len: usize,
        completion_ctx: *mut std::ffi::c_void,
        completion: rs_sdk_ffi::SignCompletionCallback,
    ) {
        completion(completion_ctx, std::ptr::null(), 0, 1, std::ptr::null());
    }
    unsafe extern "C" fn can_sign(
        _signer: *const std::ffi::c_void,
        _pubkey: *const u8,
        _pubkey_len: usize,
        _key_type: u8,
    ) -> bool {
        false
    }
    unsafe { rs_sdk_ffi::dash_sdk_signer_create(sign, can_sign, None) }
}

/// A mnemonic resolver that answers every wallet id with
/// [`TEST_PLATFORM_WALLET_MNEMONIC`](platform_wallet::test_support::TEST_PLATFORM_WALLET_MNEMONIC).
/// Destroy it with `rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy`.
pub(crate) fn test_mnemonic_resolver() -> *mut rs_sdk_ffi::MnemonicResolverHandle {
    unsafe extern "C" fn resolve(
        _ctx: *const std::ffi::c_void,
        _wallet_id_bytes: *const u8,
        out_buf: *mut c_char,
        out_capacity: usize,
        out_len: *mut usize,
    ) -> i32 {
        let phrase = platform_wallet::test_support::TEST_PLATFORM_WALLET_MNEMONIC.as_bytes();
        if phrase.len() + 1 > out_capacity {
            return rs_sdk_ffi::mnemonic_resolver_result::BUFFER_TOO_SMALL;
        }
        std::ptr::copy_nonoverlapping(phrase.as_ptr() as *const c_char, out_buf, phrase.len());
        *out_buf.add(phrase.len()) = 0;
        *out_len = phrase.len();
        rs_sdk_ffi::mnemonic_resolver_result::SUCCESS
    }
    unsafe {
        rs_sdk_ffi::dash_sdk_mnemonic_resolver_create(
            std::ptr::null_mut(),
            resolve,
            noop_resolver_destroy,
        )
    }
}

/// A key exchange secret store that answers locked to both callbacks, for calls that stop before
/// they ask it. Free it with `dash_sdk_key_exchange_secret_store_destroy`.
pub(crate) fn locked_key_exchange_store() -> *mut KeyExchangeSecretStoreHandle {
    unsafe extern "C" fn read(_: *mut c_void, _: *const u8, _: *mut u8) -> u8 {
        KEY_EXCHANGE_SECRET_STORE_LOCKED
    }
    unsafe extern "C" fn write(_: *mut c_void, _: *const u8, _: *const u8) -> u8 {
        KEY_EXCHANGE_SECRET_STORE_LOCKED
    }
    unsafe {
        dash_sdk_key_exchange_secret_store_create(KeyExchangeSecretStoreVTable {
            context: std::ptr::null_mut(),
            read_wrapping_key: Some(read),
            write_wrapping_key: Some(write),
            release: None,
        })
    }
}

/// A wallet of the test resolver's mnemonic on a mock SDK, in the handle storage, holding
/// the identity `owner`, with no keys, when one is given. The manager keeps the wallet alive.
pub(crate) fn stored_wallet(
    owner: Option<[u8; 32]>,
) -> (PlatformWalletManager<FFIPersister>, Handle) {
    let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").expect("the seed");
    let manager = mock_manager();
    let wallet = runtime()
        .block_on(manager.create_wallet_from_seed_bytes(
            key_wallet::Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        ))
        .expect("a wallet");
    if let Some(owner) = owner {
        let identity = Identity::V0(IdentityV0 {
            id: Identifier::from(owner),
            public_keys: BTreeMap::new(),
            balance: 0,
            revision: 0,
        });
        runtime().block_on(async {
            let mut wm = wallet.wallet_manager().write().await;
            wm.get_wallet_info_mut(&wallet.wallet_id())
                .expect("the wallet's info")
                .identity_manager
                .add_identity(identity, 0, wallet.wallet_id(), wallet.persister())
                .expect("the identity");
        });
    }
    (manager, PLATFORM_WALLET_STORAGE.insert(wallet))
}

/// A mnemonic resolver that reports no mnemonic stored
/// (`mnemonic_resolver_result::NOT_FOUND`) for every wallet id. Destroy it
/// with `rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy`.
pub(crate) fn missing_mnemonic_resolver() -> *mut rs_sdk_ffi::MnemonicResolverHandle {
    unsafe extern "C" fn resolve(
        _ctx: *const std::ffi::c_void,
        _wallet_id_bytes: *const u8,
        _out_buf: *mut c_char,
        _out_capacity: usize,
        _out_len: *mut usize,
    ) -> i32 {
        rs_sdk_ffi::mnemonic_resolver_result::NOT_FOUND
    }
    unsafe {
        rs_sdk_ffi::dash_sdk_mnemonic_resolver_create(
            std::ptr::null_mut(),
            resolve,
            noop_resolver_destroy,
        )
    }
}

unsafe extern "C" fn noop_resolver_destroy(_ctx: *mut std::ffi::c_void) {}

/// Runs `call` with a dangling out pointer and returns the C string it wrote,
/// or `None` for a null one, or the failure code. A failure must leave the
/// pointer null.
pub(crate) fn out_string(
    call: impl FnOnce(*mut *mut c_char) -> PlatformWalletFFIResult,
) -> Result<Option<String>, PlatformWalletFFIResultCode> {
    let mut out: *mut c_char = NonNull::dangling().as_ptr();
    let r = call(&mut out);
    if r.code != PlatformWalletFFIResultCode::Success {
        assert!(out.is_null());
        return Err(r.code);
    }
    if out.is_null() {
        return Ok(None);
    }
    let string = unsafe { CStr::from_ptr(out) }.to_str().unwrap().to_owned();
    unsafe { platform_wallet_free_string(out) };
    Ok(Some(string))
}

// Viewing-key callbacks that store nothing and load nothing: enough for a
// persister to declare `SHIELDED_VIEWING_KEYS`, which a seed-backed shielded
// bind requires.
#[cfg(feature = "shielded")]
pub(crate) unsafe extern "C" fn noop_persist_viewing_keys(
    _ctx: *mut std::ffi::c_void,
    _wallet_id: *const u8,
    _entries: *const crate::shielded_persistence::ShieldedViewingKeyFFI,
    _count: usize,
) -> i32 {
    0
}
#[cfg(feature = "shielded")]
pub(crate) unsafe extern "C" fn noop_load_viewing_keys(
    _ctx: *mut std::ffi::c_void,
    out_entries: *mut *const crate::shielded_persistence::ShieldedViewingKeyRestoreFFI,
    out_count: *mut usize,
) -> i32 {
    *out_entries = std::ptr::null();
    *out_count = 0;
    0
}
#[cfg(feature = "shielded")]
pub(crate) unsafe extern "C" fn noop_free_viewing_keys(
    _ctx: *mut std::ffi::c_void,
    _entries: *const crate::shielded_persistence::ShieldedViewingKeyRestoreFFI,
    _count: usize,
) {
}

/// Another call for the same request executed while the host looked its phrase up: this one is
/// told so once, as not sent, and `signer` signed nothing for it.
#[track_caller]
pub(crate) fn assert_overtaken(
    result: &PlatformWalletFFIResult,
    signer: &HostSigner,
    resolver: &CountingResolver,
) {
    assert_eq!(resolver.asked(), 1);
    assert_eq!(
        result.code,
        PlatformWalletFFIResultCode::ErrorEarlierOperationExecuted,
        "{}",
        message(result)
    );
    assert_eq!(
        result.payment_delivery,
        PlatformWalletFFIPaymentDelivery::NotSent
    );
    assert!(signer.asked().is_empty());
}

/// The message of a failed or explained result.
pub(crate) fn message(result: &PlatformWalletFFIResult) -> String {
    assert!(!result.message.is_null(), "the result carries a message");
    unsafe { CStr::from_ptr(result.message) }
        .to_string_lossy()
        .into_owned()
}

/// The Platform addresses of a wallet, with the wallet they belong to: they do not keep it alive
/// themselves, and spend nothing once it is gone.
pub(crate) struct AddressesOfWallet(Arc<PlatformWallet>);

impl Deref for AddressesOfWallet {
    type Target = PlatformAddressWallet;

    fn deref(&self) -> &PlatformAddressWallet {
        self.0.platform()
    }
}

/// A wallet of the test mnemonic over `sdk`, on a host that stores its
/// `P2pqkh` addresses or on one that does not.
pub(crate) fn wallet_over(sdk: dash_sdk::Sdk, persister: FFIPersister) -> AddressesOfWallet {
    let manager = mock_manager_over(sdk, persister);
    let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").expect("the seed");
    AddressesOfWallet(
        runtime()
            .block_on(manager.create_wallet_from_seed_bytes(
                dashcore::Network::Testnet,
                &seed,
                key_wallet::wallet::initialization::WalletAccountCreationOptions::Default,
                Some(0),
            ))
            .expect("create wallet"),
    )
}

pub(crate) fn mock_sdk() -> dash_sdk::Sdk {
    dash_sdk::SdkBuilder::new_mock()
        .with_network(dashcore::Network::Testnet)
        .build()
        .expect("mock sdk")
}

/// `sdk` answers a request for exactly the addresses in `balances` with
/// the balance of each.
pub(crate) fn expect_balances(sdk: &dash_sdk::Sdk, balances: &[(PlatformAddress, Credits)]) {
    let answer: AddressInfos = balances
        .iter()
        .map(|(address, balance)| {
            let info = AddressInfo {
                address: *address,
                nonce: 4,
                balance: *balance,
            };
            (*address, Some(info))
        })
        .collect();
    let mut sdk = sdk.clone();
    runtime().block_on(async {
        sdk.mock()
            .expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(
                balances
                    .iter()
                    .map(|(address, _)| *address)
                    .collect::<BTreeSet<_>>(),
                Some(answer),
            )
            .await
            .expect("the expectation is taken");
    });
}

/// A host signer that records what it is asked to sign for and answers every
/// request with 65 bytes. By default it says it holds no key: a spend whose
/// inputs the wallet chooses then leaves the `P2pkh` addresses out.
#[derive(Default)]
pub(crate) struct HostSigner {
    holds_keys: bool,
    offered: Mutex<BTreeSet<Vec<u8>>>,
    asked: Mutex<Vec<Vec<u8>>>,
}

impl HostSigner {
    /// One that says it holds the key of every address.
    pub(crate) fn holding_every_key() -> Self {
        Self {
            holds_keys: true,
            ..Self::default()
        }
    }

    pub(crate) fn handle(&self) -> *mut SignerHandle {
        unsafe extern "C" fn sign(
            signer: *const c_void,
            pubkey: *const u8,
            pubkey_len: usize,
            _key_type: u8,
            _data: *const u8,
            _data_len: usize,
            completion_ctx: *mut c_void,
            completion: rs_sdk_ffi::SignCompletionCallback,
        ) {
            let asked = std::slice::from_raw_parts(pubkey, pubkey_len).to_vec();
            (*(signer as *const HostSigner))
                .asked
                .lock()
                .expect("not poisoned")
                .push(asked);
            let signature = [7u8; 65];
            completion(
                completion_ctx,
                signature.as_ptr(),
                signature.len(),
                0,
                std::ptr::null(),
            );
        }
        unsafe extern "C" fn can_sign(
            signer: *const c_void,
            pubkey: *const u8,
            pubkey_len: usize,
            _key_type: u8,
        ) -> bool {
            let signer = &*(signer as *const HostSigner);
            let offered = std::slice::from_raw_parts(pubkey, pubkey_len).to_vec();
            signer.offered.lock().expect("not poisoned").insert(offered);
            signer.holds_keys
        }
        unsafe {
            rs_sdk_ffi::dash_sdk_signer_create_with_ctx(
                self as *const Self as *mut c_void,
                sign,
                can_sign,
                None,
            )
        }
    }

    /// The hashes of the addresses it was asked whether it holds the key of.
    pub(crate) fn offered(&self) -> BTreeSet<Vec<u8>> {
        self.offered.lock().expect("not poisoned").clone()
    }

    pub(crate) fn asked(&self) -> Vec<Vec<u8>> {
        self.asked.lock().expect("not poisoned").clone()
    }
}

/// A resolver that counts its calls and answers with `phrase`, or with
/// `NOT_FOUND` when there is none.
pub(crate) struct CountingResolver {
    asked: AtomicUsize,
    phrase: Option<&'static str>,
    meanwhile: Box<dyn Fn() + Send + Sync>,
}

impl CountingResolver {
    pub(crate) fn new(phrase: Option<&'static str>) -> Self {
        Self {
            asked: AtomicUsize::new(0),
            phrase,
            meanwhile: Box::new(|| ()),
        }
    }

    /// What happens while the host looks the phrase up.
    pub(crate) fn meanwhile(self, happens: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            meanwhile: Box::new(happens),
            ..self
        }
    }

    pub(crate) fn handle(&self) -> *mut MnemonicResolverHandle {
        unsafe extern "C" fn resolve(
            ctx: *const c_void,
            _wallet_id_bytes: *const u8,
            out_buf: *mut c_char,
            out_capacity: usize,
            out_len: *mut usize,
        ) -> i32 {
            let resolver = &*(ctx as *const CountingResolver);
            resolver.asked.fetch_add(1, Ordering::SeqCst);
            (resolver.meanwhile)();
            let Some(phrase) = resolver.phrase else {
                return rs_sdk_ffi::mnemonic_resolver_result::NOT_FOUND;
            };
            assert!(phrase.len() < out_capacity);
            std::ptr::copy_nonoverlapping(phrase.as_ptr() as *const c_char, out_buf, phrase.len());
            *out_buf.add(phrase.len()) = 0;
            *out_len = phrase.len();
            rs_sdk_ffi::mnemonic_resolver_result::SUCCESS
        }
        unsafe extern "C" fn destroy(_ctx: *mut c_void) {}
        unsafe {
            rs_sdk_ffi::dash_sdk_mnemonic_resolver_create(
                self as *const Self as *mut c_void,
                resolve,
                destroy,
            )
        }
    }

    pub(crate) fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}

/// Knows the one contract it is made with, for calls that ask for DashPay's before they fetch.
pub(crate) struct DashpayProvider(pub(crate) Arc<DataContract>);

impl ContextProvider for DashpayProvider {
    fn get_data_contract(
        &self,
        id: &Identifier,
        _platform_version: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        Ok((*id == self.0.id()).then(|| Arc::clone(&self.0)))
    }
    fn get_token_configuration(
        &self,
        _token_id: &Identifier,
    ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
        Ok(None)
    }
    fn get_quorum_public_key(
        &self,
        _quorum_type: u32,
        _quorum_hash: [u8; 32],
        _core_chain_locked_height: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        Err(ContextProviderError::Config(
            "no quorum keys in this test".into(),
        ))
    }
    fn get_platform_activation_height(&self) -> Result<u32, ContextProviderError> {
        Ok(1)
    }
}

/// [`mock_sdk`] that knows DashPay's contract, with that contract.
pub(crate) fn mock_sdk_with_dashpay() -> (dash_sdk::Sdk, Arc<DataContract>) {
    mock_sdk_with(SystemDataContract::Dashpay)
}

/// [`mock_sdk`] on a network where the username `label` belongs to `owner`.
pub(crate) async fn mock_sdk_with_name(label: &str, owner: [u8; 32]) -> dash_sdk::Sdk {
    let (mut sdk, contract) = mock_sdk_with(SystemDataContract::DPNS);
    sdk.mock()
        .expect_fetch(contract.id(), Some(contract.as_ref().clone()))
        .await
        .expect("the expectation is taken");
    let mut query = DocumentQuery::new(contract, "domain").expect("a query");
    query.where_clauses = [
        ("normalizedParentDomainName", "dash".to_string()),
        ("normalizedLabel", convert_to_homograph_safe_chars(label)),
    ]
    .map(|(field, value)| WhereClause {
        field: field.into(),
        operator: WhereOperator::Equal,
        value: Value::Text(value),
    })
    .to_vec();
    query.limit = 1;
    let records = vec![(Value::Text("identity".into()), Value::Identifier(owner))];
    let domain = Document::V0(DocumentV0 {
        id: Identifier::from([0xD0; 32]),
        owner_id: Identifier::from(owner),
        properties: BTreeMap::from([("records".to_string(), Value::Map(records))]),
        revision: Some(1),
        ..Default::default()
    });
    sdk.mock()
        .expect_fetch_many::<Identifier, Document, _, Documents>(
            query,
            Some(Documents::from_iter([(domain.id(), Some(domain))])),
        )
        .await
        .expect("the expectation is taken");
    sdk
}

fn mock_sdk_with(contract: SystemDataContract) -> (dash_sdk::Sdk, Arc<DataContract>) {
    let contract =
        load_system_data_contract(contract, PlatformVersion::latest()).expect("a bundled contract");
    let contract = Arc::new(contract);
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(dashcore::Network::Testnet)
        .with_version(PlatformVersion::latest())
        .with_context_provider(DashpayProvider(Arc::clone(&contract)))
        .build()
        .expect("mock sdk");
    (sdk, contract)
}

/// The query for DashPay's public contact requests whose `field` is `identity`, from the first on.
pub(crate) fn contact_requests_with(
    contract: &Arc<DataContract>,
    field: &str,
    identity: [u8; 32],
) -> DocumentQuery {
    let mut query = DocumentQuery::new(Arc::clone(contract), "contactRequest").expect("a query");
    query.where_clauses = vec![WhereClause {
        field: field.into(),
        operator: WhereOperator::Equal,
        value: Value::Identifier(identity),
    }];
    query.order_by_clauses = vec![OrderClause {
        field: "$createdAt".into(),
        ascending: true,
    }];
    query.limit = 100;
    query
}
