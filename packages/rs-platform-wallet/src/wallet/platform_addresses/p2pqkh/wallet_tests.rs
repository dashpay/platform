//! The `P2pqkh` addresses of a wallet registered with the manager: derived while it holds its
//! seed, held and stored once it does not, proven by a transition's proof, and topped up when
//! the seed is handed in again.

use crate::test_support::prelude::*;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Mutex,
};

use dash_sdk::{
    platform::address_sync::AddressFunds,
    query_types::{AddressInfo, AddressInfos},
};
use dpp::address_funds::{AddressFundsFeeStrategyStep, AddressWitness};
use dpp::identity::core_script::CoreScript;
use dpp::identity::signer::Signer;
use dpp::identity::KeyType;
use zeroize::Zeroizing;

use super::{
    book::{P2pqkhAddressBook, P2pqkhAddressEntry, P2PQKH_GAP_LIMIT},
    derivation::{P2pqkhAddressBranch, DEFAULT_P2PQKH_KEY_TYPE},
    wallet::p2pqkh_addresses_since,
};
use crate::{
    changeset::{PlatformAddressChangeSet, PlatformAddressSyncStartState},
    error::PaymentDelivery,
    events::EventHandler,
    test_support::{cold_mock_sdk_on_network_at, pinned_mock_sdk_on_network_at},
    wallet::platform_addresses::InputSelection,
};

const MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

const FIRST_ADDRESS: &str = "d95bdf5e780ea9607d2ca93bdeb74b348c2dd029117f45ae91e44476db446d45";

/// Records the `P2pqkh` entries of every store round.
#[derive(Default)]
struct RecordingPersister {
    p2pqkh: Mutex<Vec<P2pqkhAddressEntry>>,
    calls: AtomicUsize,
    refusing: AtomicBool,
    refusing_flushes: AtomicBool,
    forgets_p2pqkh_addresses: bool,
}

impl RecordingPersister {
    fn take(&self) -> Vec<P2pqkhAddressEntry> {
        std::mem::take(&mut *self.p2pqkh.lock().unwrap())
    }

    fn refuse_stores(&self, refuse: bool) {
        self.refusing.store(refuse, Ordering::SeqCst);
    }

    fn refuse_flushes(&self, refuse: bool) {
        self.refusing_flushes.store(refuse, Ordering::SeqCst);
    }
}

impl PlatformWalletPersistence for RecordingPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.refusing.load(Ordering::SeqCst) {
            return Err(PersistenceError::backend(std::io::Error::other(
                "the store refuses",
            )));
        }
        if let Some(addresses) = changeset.platform_addresses {
            self.p2pqkh
                .lock()
                .unwrap()
                .extend(addresses.p2pqkh_addresses);
        }
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.refusing_flushes.load(Ordering::SeqCst) {
            return Err(PersistenceError::backend(std::io::Error::other(
                "the flush fails",
            )));
        }
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }

    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        if self.forgets_p2pqkh_addresses {
            PersistenceCapabilities::NONE
        } else {
            PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES
        }
    }
}

/// A backend that implements the store-side reset, over a [`RecordingPersister`]. It keeps the
/// order in which platform address writes and resets reached it, and can refuse a reset.
#[derive(Default)]
struct ResettingPersister {
    inner: RecordingPersister,
    log: Mutex<Vec<&'static str>>,
    refusing_resets: AtomicBool,
}

impl ResettingPersister {
    fn log(&self) -> Vec<&'static str> {
        self.log.lock().unwrap().clone()
    }
}

impl PlatformWalletPersistence for ResettingPersister {
    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if changeset.platform_addresses.is_some() {
            self.log.lock().unwrap().push("write");
        }
        self.inner.store(wallet_id, changeset)
    }

    fn flush(&self, wallet_id: WalletId) -> Result<(), PersistenceError> {
        self.inner.flush(wallet_id)
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        self.inner.load()
    }

    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        self.inner.persistence_capabilities()
    }

    fn reset_platform_address_state(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        if self.refusing_resets.load(Ordering::SeqCst) {
            return Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Transient,
                std::io::Error::other("the store refuses the reset"),
            ));
        }
        self.log.lock().unwrap().push("reset");
        Ok(())
    }
}

struct NoopEventHandler;
impl EventHandler for NoopEventHandler {}
impl PlatformEventHandler for NoopEventHandler {}

fn seed() -> Zeroizing<[u8; 64]> {
    Mnemonic::from_phrase(MNEMONIC).unwrap().to_seed("")
}

fn branch() -> P2pqkhAddressBranch {
    P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE)
}

async fn registered_wallet() -> (Arc<PlatformWallet>, Arc<RecordingPersister>) {
    registered_wallet_on(RecordingPersister::default()).await
}

async fn registered_wallet_on(
    persister: RecordingPersister,
) -> (Arc<PlatformWallet>, Arc<RecordingPersister>) {
    let sdk = dash_sdk::Sdk::new_mock();
    registered_wallet_with(sdk, persister).await
}

async fn registered_wallet_with(
    sdk: dash_sdk::Sdk,
    persister: RecordingPersister,
) -> (Arc<PlatformWallet>, Arc<RecordingPersister>) {
    registered_wallet_on_backend(sdk, persister).await
}

async fn registered_wallet_on_backend<P: PlatformWalletPersistence + 'static>(
    sdk: dash_sdk::Sdk,
    persister: P,
) -> (Arc<PlatformWallet>, Arc<P>) {
    let sdk = Arc::new(sdk);
    let persister = Arc::new(persister);
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&persister),
        event_handler,
    ));
    let wallet = manager.seeded_wallet(Network::Testnet, &seed()).await;
    (wallet, persister)
}

fn holds(address: PlatformAddress, balance: u64, nonce: u32) -> AddressInfos {
    let mut address_infos = AddressInfos::new();
    address_infos.insert(
        address,
        Some(AddressInfo {
            address,
            nonce,
            balance,
        }),
    );
    address_infos
}

#[tokio::test]
async fn should_hold_and_store_the_first_addresses_of_a_registered_wallet() {
    let (wallet, persister) = registered_wallet().await;
    let platform = wallet.platform();

    let (seedless, accounts) = {
        let wm = wallet.wallet_manager().read().await;
        let core = wm.get_wallet(&wallet.wallet_id()).unwrap();
        (
            core.wallet_seed_bytes().is_none(),
            core.accounts.platform_payment_accounts.len(),
        )
    };
    assert!(seedless);
    assert!(accounts > 0);

    let addresses = platform.p2pqkh_addresses();
    assert_eq!(addresses.len(), accounts * P2PQKH_GAP_LIMIT as usize);
    assert_eq!(addresses[0].slot, branch().slot(0));
    assert_eq!(hex::encode(addresses[0].hash), FIRST_ADDRESS);
    assert!(addresses.iter().all(|record| record.funds.is_none()));

    let receive = platform
        .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
        .await
        .unwrap();
    assert_eq!(receive, addresses[0].address());
    assert!(platform.holds_p2pqkh_address(&receive));
    assert_eq!(
        platform
            .p2pqkh_addresses_to_derive(DEFAULT_P2PQKH_KEY_TYPE)
            .await
            .unwrap(),
        0
    );

    assert!(matches!(
        platform
            .p2pqkh_addresses_to_derive(KeyType::ECDSA_SECP256K1)
            .await,
        Err(PlatformWalletError::KeyDerivation(_))
    ));

    let stored = persister.take();
    assert_eq!(stored.len(), addresses.len());
    assert!(stored
        .iter()
        .all(|entry| entry.wallet_id == wallet.wallet_id() && entry.funds.is_none()));
    assert_eq!(stored[0].hash, addresses[0].hash);
}

#[tokio::test]
async fn should_hold_no_address_on_a_backend_that_does_not_store_them() {
    let (wallet, persister) = registered_wallet_on(RecordingPersister {
        forgets_p2pqkh_addresses: true,
        ..Default::default()
    })
    .await;
    let platform = wallet.platform();

    assert!(platform.p2pqkh_addresses().is_empty());
    assert!(persister.take().is_empty());
    assert_matches!(
        platform
            .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
            .await,
        Err(PlatformWalletError::AddressNotFound(_))
    );
    assert_matches!(
        platform
            .derive_p2pqkh_addresses(&seed(), DEFAULT_P2PQKH_KEY_TYPE)
            .await,
        Err(PlatformWalletError::P2pqkhAddressStorageUnsupported)
    );
    assert_matches!(
        platform
            .p2pqkh_addresses_to_derive(DEFAULT_P2PQKH_KEY_TYPE)
            .await,
        Err(PlatformWalletError::P2pqkhAddressStorageUnsupported)
    );
    assert!(platform.p2pqkh_addresses().is_empty());
    assert!(persister.take().is_empty());
}

#[tokio::test]
async fn should_refuse_to_derive_from_the_seed_of_another_wallet() {
    let (wallet, persister) = registered_wallet().await;
    let platform = wallet.platform();
    let before = platform.p2pqkh_addresses();
    persister.take();

    let mut other = *seed();
    other[0] ^= 1;
    assert_matches!(
        platform
            .derive_p2pqkh_addresses(&other, DEFAULT_P2PQKH_KEY_TYPE)
            .await,
        Err(PlatformWalletError::SeedMismatch { .. })
    );
    assert_matches!(
        platform
            .derive_p2pqkh_addresses(&other, dpp::identity::KeyType::SLH_DSA_SHA2_128S)
            .await,
        Err(PlatformWalletError::SeedMismatch { .. })
    );
    assert_eq!(platform.p2pqkh_addresses(), before);
    assert!(persister.take().is_empty());
}

#[tokio::test]
async fn should_refuse_a_key_type_an_address_may_not_use() {
    let (wallet, _persister) = registered_wallet().await;
    assert_matches!(
        wallet
            .platform()
            .derive_p2pqkh_addresses(&seed(), dpp::identity::KeyType::ECDSA_SECP256K1)
            .await,
        Err(PlatformWalletError::KeyDerivation(_))
    );
}

#[tokio::test]
async fn should_record_what_a_transition_proves_and_derive_past_a_used_address() {
    let (wallet, persister) = registered_wallet().await;
    let platform = wallet.platform();
    let addresses = platform.p2pqkh_addresses();
    persister.take();

    let credited = addresses[3];
    let changeset = platform
        .reconcile_address_infos(&holds(credited.address(), 50_000, 0), 100, "test")
        .await;
    let proven = AddressFunds {
        balance: 50_000,
        nonce: 0,
        as_of_height: 100,
    };
    assert_eq!(changeset.p2pqkh_addresses.len(), 1);
    assert_eq!(changeset.p2pqkh_addresses[0].slot, credited.slot);
    assert_eq!(changeset.p2pqkh_addresses[0].funds, Some(proven));
    assert_eq!(persister.take(), changeset.p2pqkh_addresses);
    assert_eq!(platform.p2pqkh_balance().proven, 50_000);
    assert!(!platform.p2pqkh_balance().is_complete());
    assert_eq!(platform.p2pqkh_addresses()[3].funds, Some(proven));
    assert_eq!(platform.total_credits().await, 50_000);

    let changeset = platform
        .reconcile_address_infos(&holds(credited.address(), 1, 0), 90, "test")
        .await;
    assert!(changeset.p2pqkh_addresses.is_empty());
    assert_eq!(platform.p2pqkh_balance().proven, 50_000);
    let changeset = platform
        .reconcile_address_infos(&holds(PlatformAddress::P2pqkh([9; 32]), 7, 0), 101, "test")
        .await;
    assert!(changeset.p2pqkh_addresses.is_empty());
    assert!(persister.take().is_empty());

    assert_eq!(
        platform
            .p2pqkh_addresses_to_derive(DEFAULT_P2PQKH_KEY_TYPE)
            .await
            .unwrap(),
        4
    );
    let derived = platform
        .derive_p2pqkh_addresses(&seed(), DEFAULT_P2PQKH_KEY_TYPE)
        .await
        .unwrap();
    assert_eq!(
        derived
            .iter()
            .map(|record| record.slot.address_index)
            .collect::<Vec<_>>(),
        vec![20, 21, 22, 23]
    );
    let stored = persister.take();
    assert_eq!(stored.len(), 4);
    assert!(stored.iter().all(|entry| entry.funds.is_none()));
    assert_eq!(platform.p2pqkh_addresses().len(), addresses.len() + 4);

    assert!(platform
        .derive_p2pqkh_addresses(&seed(), DEFAULT_P2PQKH_KEY_TYPE)
        .await
        .expect("the wallet's own seed")
        .is_empty());
    assert!(persister.take().is_empty());
    assert_eq!(
        platform
            .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
            .await
            .unwrap(),
        addresses[0].address()
    );
}

#[tokio::test]
async fn should_derive_a_branch_of_another_key_type_on_request() {
    let (wallet, _persister) = registered_wallet().await;
    let platform = wallet.platform();
    let slh_dsa = KeyType::SLH_DSA_SHA2_128S;
    assert_matches!(
        platform.p2pqkh_receive_address(0, slh_dsa).await,
        Err(PlatformWalletError::AddressNotFound(_))
    );

    let before = platform.p2pqkh_addresses().len();
    let derived = platform
        .derive_p2pqkh_addresses(&seed(), slh_dsa)
        .await
        .unwrap();
    assert!(!derived.is_empty());
    assert!(derived
        .iter()
        .all(|record| record.slot.branch.key_type == slh_dsa));
    assert_eq!(platform.p2pqkh_addresses().len(), before + derived.len());
    assert_ne!(
        platform.p2pqkh_receive_address(0, slh_dsa).await.unwrap(),
        platform
            .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn should_take_no_seed_for_a_wallet_without_a_platform_payment_account() {
    let sdk = fixtures::mock_sdk();
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::new(RecordingPersister::default()),
        event_handler,
    ));
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed(),
            WalletAccountCreationOptions::BIP44AccountsOnly([ChildIndex::ZERO].into()),
            Some(0),
        )
        .await
        .unwrap();
    let platform = wallet.platform();
    assert!(platform.p2pqkh_addresses().is_empty());

    let mut other = *seed();
    other[0] ^= 1;
    for candidate in [*seed(), other] {
        assert_matches!(
            platform.p2pqkh_signer(&candidate).await,
            Err(PlatformWalletError::AccountNotFound(_))
        );
        assert_matches!(
            platform
                .derive_p2pqkh_addresses(&candidate, DEFAULT_P2PQKH_KEY_TYPE)
                .await,
            Err(PlatformWalletError::AccountNotFound(_))
        );
    }
    assert!(matches!(
        platform
            .p2pqkh_addresses_to_derive(DEFAULT_P2PQKH_KEY_TYPE)
            .await,
        Err(PlatformWalletError::AccountNotFound(_))
    ));
}

/// A handle kept past the wallet's removal offers no address: the wallet registered under the
/// id now, if any, need not watch what that handle holds.
#[tokio::test]
async fn should_offer_no_receive_address_once_the_wallet_is_removed() {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::new(RecordingPersister::default()),
        event_handler,
    ));
    let register = || async {
        manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed(),
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("the wallet registers")
    };
    let wallet = register().await;
    let kept = wallet.platform().clone();
    assert!(kept
        .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
        .await
        .is_ok());

    manager
        .remove_wallet(&wallet.wallet_id())
        .await
        .expect("the wallet is removed");
    assert!(matches!(
        kept.p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
            .await,
        Err(PlatformWalletError::WalletNotFound(_))
    ));

    // The same seed registered again is another registration: the kept handle stays refused,
    // the new wallet offers its own.
    let again = register().await;
    let own = again.platform().p2pqkh_addresses()[0].address();
    let spend = InputSelection::Explicit([(own, 1)].into());
    assert_matches!(
        kept.transfer_needs_p2pqkh_seed(0, &spend).await,
        Err(PlatformWalletError::WalletRemovedBeforeSend(_))
    );
    assert_matches!(
        kept.p2pqkh_signer(&seed()).await,
        Err(PlatformWalletError::WalletRemovedBeforeSend(_))
    );
    assert!(again
        .platform()
        .transfer_needs_p2pqkh_seed(0, &spend)
        .await
        .unwrap());
    assert!(matches!(
        kept.p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
            .await,
        Err(PlatformWalletError::WalletNotFound(_))
    ));
    assert!(again
        .platform()
        .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
        .await
        .is_ok());
}

/// Signs for every `P2pkh` address, and removes the wallet when it makes the signature
/// `removes_at`, counted from 1.
struct RemovingSigner {
    manager: Arc<PlatformWalletManager<RecordingPersister>>,
    wallet_id: WalletId,
    removes_at: usize,
    signed: AtomicUsize,
}

impl std::fmt::Debug for RemovingSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RemovingSigner")
    }
}

#[async_trait::async_trait]
impl Signer<PlatformAddress> for RemovingSigner {
    async fn sign(
        &self,
        _key: &PlatformAddress,
        _data: &[u8],
    ) -> Result<dpp::platform_value::BinaryData, dpp::ProtocolError> {
        unreachable!("a transfer asks for witnesses")
    }

    async fn sign_create_witness(
        &self,
        _key: &PlatformAddress,
        _data: &[u8],
    ) -> Result<AddressWitness, dpp::ProtocolError> {
        if self.signed.fetch_add(1, Ordering::SeqCst) + 1 == self.removes_at {
            self.manager
                .remove_wallet(&self.wallet_id)
                .await
                .expect("the wallet is removed while the host signs");
        }
        Ok(AddressWitness::P2pkh {
            signature: vec![0; 65].into(),
        })
    }

    fn can_sign_with(&self, key: &PlatformAddress) -> bool {
        !key.is_p2pqkh()
    }
}

/// A removal goes through while the host signs, also when it signed for another input already,
/// and the transfer or withdrawal it was signing is not sent.
#[tokio::test]
async fn should_not_send_a_spend_of_a_wallet_removed_while_the_host_signs() {
    for (removes_at, with_seed, to_core) in [
        (1, true, false),
        (2, true, false),
        (1, false, false),
        (2, false, false),
        (0, true, false),
        (1, true, true),
        (2, true, true),
        (1, false, true),
        (0, true, true),
    ] {
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        // A transfer asks which version the network runs before it pays to an address.
        sdk.mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
            .expect("a mock SDK takes a verified version");
        let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(
            sdk,
            Arc::new(RecordingPersister::default()),
            event_handler,
        ));
        let wallet = manager.seeded_wallet(Network::Testnet, &seed()).await;
        let platform = wallet.platform();
        let mut inputs = vec![
            PlatformAddress::P2pkh([1; 20]),
            PlatformAddress::P2pkh([2; 20]),
        ];
        if with_seed {
            inputs.push(platform.p2pqkh_addresses()[0].address());
        }
        let credits = 1_000_000_000;
        let paid = credits * inputs.len() as u64;
        let inputs =
            InputSelection::ExplicitWithNonces(inputs.iter().map(|a| (*a, (1, credits))).collect());
        let fee_strategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];
        let seed = with_seed.then(|| Zeroizing::new(*seed()));
        let host = RemovingSigner {
            manager: Arc::clone(&manager),
            wallet_id: wallet.wallet_id(),
            removes_at,
            signed: AtomicUsize::new(0),
        };

        let error = tokio::time::timeout(Duration::from_secs(60), async {
            if to_core {
                let to = CoreScript::new_p2pkh([0x33; 20]);
                platform
                    .withdraw_with_p2pqkh_seed(0, inputs, to, 1, fee_strategy, seed, &host)
                    .await
            } else {
                let to = [(PlatformAddress::P2pqkh([0x33; 32]), paid)].into();
                platform
                    .transfer_with_p2pqkh_seed(0, inputs, to, fee_strategy, seed, &host)
                    .await
            }
        })
        .await
        .expect("the removal does not wait for the spend that waits for it")
        .expect_err("the mock SDK sends nothing");

        let removed = matches!(error, PlatformWalletError::WalletRemovedBeforeSend(_));
        assert_eq!(
            removed,
            removes_at != 0,
            "{removes_at} {with_seed} {to_core}: {error:?}"
        );
    }
}

#[tokio::test]
async fn should_build_a_signer_for_its_addresses_from_its_own_seed_only() {
    let (wallet, _persister) = registered_wallet().await;
    let platform = wallet.platform();
    let addresses = platform.p2pqkh_addresses();

    let mut other = *seed();
    other[0] ^= 1;
    assert_matches!(
        platform.p2pqkh_signer(&other).await,
        Err(PlatformWalletError::SeedMismatch { .. })
    );

    let signer = platform.p2pqkh_signer(&seed()).await.unwrap();
    let data = b"signable bytes";
    for record in [addresses[0], addresses[19]] {
        let address = record.address();
        assert!(signer.can_sign_with(&address));
        let witness = signer.sign_create_witness(&address, data).await.unwrap();
        address
            .verify_bytes_against_witness(&witness, None, data, PlatformVersion::latest())
            .unwrap();
    }
    assert!(!signer.can_sign_with(&PlatformAddress::P2pqkh([9; 32])));
}

/// A transfer needs the seed only when it may take from a `P2pqkh` address the wallet holds: a
/// named one, or any of the account when the wallet chooses the inputs. Naming one the wallet
/// does not hold is refused.
#[tokio::test]
async fn should_say_which_transfers_need_the_seed() {
    let (wallet, _persister) = registered_wallet().await;
    let platform = wallet.platform();
    let own = platform.p2pqkh_addresses()[3].address();
    let foreign = PlatformAddress::P2pqkh([9; 32]);
    let classical = PlatformAddress::P2pkh([9; 20]);
    let naming = |inputs: &[PlatformAddress]| {
        [
            InputSelection::Explicit(inputs.iter().map(|a| (*a, 1)).collect()),
            InputSelection::ExplicitWithNonces(inputs.iter().map(|a| (*a, (1, 1))).collect()),
        ]
    };

    for (inputs, needed) in [
        (vec![own], true),
        (vec![classical, own], true),
        (vec![classical], false),
        (vec![], false),
    ] {
        for selection in naming(&inputs) {
            assert_eq!(
                platform
                    .transfer_needs_p2pqkh_seed(0, &selection)
                    .await
                    .unwrap(),
                needed,
                "{inputs:?}"
            );
        }
    }
    for selection in naming(&[own, foreign]) {
        assert_matches!(
            platform.transfer_needs_p2pqkh_seed(0, &selection).await,
            Err(PlatformWalletError::RefusedBeforeDispatch { .. })
        );
    }
    for (account_index, needed) in [(0, true), (1, false)] {
        assert_eq!(
            platform
                .transfer_needs_p2pqkh_seed(account_index, &InputSelection::Auto)
                .await
                .unwrap(),
            needed
        );
    }
    let withdrawal_only = platform
        .transfer_needs_p2pqkh_seed(0, &InputSelection::AutoForAmount(1))
        .await
        .unwrap_err();
    assert_eq!(withdrawal_only.payment_delivery(), PaymentDelivery::NotSent);
    assert_matches!(withdrawal_only, PlatformWalletError::InvalidParameter(_));
    for (account_index, needed) in [(0, true), (1, false)] {
        for selection in [InputSelection::Auto, InputSelection::AutoForAmount(1)] {
            assert_eq!(
                platform
                    .withdrawal_needs_p2pqkh_seed(account_index, &selection)
                    .await
                    .unwrap(),
                needed
            );
        }
    }
}

#[tokio::test]
async fn should_not_need_the_seed_on_a_network_below_the_address_type() {
    let since = PlatformAddress::P2pqkh([0; 32]).initial_protocol_version();
    let sdk = pinned_mock_sdk_on_network_at(since - 1);
    let (wallet, _persister) = registered_wallet_with(sdk, RecordingPersister::default()).await;
    let platform = wallet.platform();
    let own = platform.p2pqkh_addresses()[0].address();
    for selection in [
        InputSelection::Auto,
        InputSelection::Explicit([(own, 1)].into()),
    ] {
        let needed = platform.transfer_needs_p2pqkh_seed(0, &selection).await;
        assert!(!matches!(needed, Ok(true)), "{needed:?}");
        let needed = platform.withdrawal_needs_p2pqkh_seed(0, &selection).await;
        assert!(!matches!(needed, Ok(true)), "{needed:?}");
    }
}

/// Funding an identity with the wallet choosing the inputs needs the seed when the account
/// holds a `P2pqkh` address and the network has the address type, and not below it.
#[tokio::test]
async fn should_say_whether_funding_an_identity_needs_the_seed() {
    let (wallet, _persister) = registered_wallet().await;
    for (account_index, needed) in [(0, true), (1, false)] {
        assert_eq!(
            wallet
                .platform()
                .identity_funding_needs_p2pqkh_seed(account_index)
                .await
                .unwrap(),
            needed
        );
    }

    let since = PlatformAddress::P2pqkh([0; 32]).initial_protocol_version();
    let sdk = pinned_mock_sdk_on_network_at(since - 1);
    let (wallet, _persister) = registered_wallet_with(sdk, RecordingPersister::default()).await;
    let needed = wallet
        .platform()
        .identity_funding_needs_p2pqkh_seed(0)
        .await;
    assert!(matches!(needed, Ok(false)), "{needed:?}");
}

#[tokio::test]
async fn should_take_stored_states_into_the_addresses_it_holds() {
    let (wallet, _persister) = registered_wallet().await;
    let platform = wallet.platform();
    let addresses = platform.p2pqkh_addresses();
    let proven = AddressFunds {
        balance: 9_000,
        nonce: 1,
        as_of_height: 77,
    };

    let mut stored = P2pqkhAddressBook::default();
    assert!(stored.restore(addresses[2].slot, addresses[2].hash, Some(proven), true));
    assert!(stored.restore(addresses[5].slot, [0xEE; 32], Some(proven), true));
    platform
        .initialize_from_persisted(PlatformAddressSyncStartState {
            p2pqkh: stored,
            ..Default::default()
        })
        .await
        .unwrap();

    let restored = platform.p2pqkh_addresses();
    assert_eq!(restored.len(), addresses.len());
    assert_eq!(restored[2].funds, Some(proven));
    assert_eq!(restored[5].hash, addresses[5].hash);
    assert_eq!(restored[5].funds, None);
    assert_eq!(platform.p2pqkh_balance().proven, 9_000);

    platform
        .reconcile_address_infos(&holds(addresses[2].address(), 0, 2), 90, "test")
        .await;
    let mut stale = P2pqkhAddressBook::default();
    assert!(stale.restore(addresses[2].slot, addresses[2].hash, Some(proven), true));
    platform
        .initialize_from_persisted(PlatformAddressSyncStartState {
            p2pqkh: stale,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(platform.p2pqkh_balance().proven, 0);
    assert_eq!(
        platform.p2pqkh_addresses()[2].funds,
        Some(AddressFunds {
            balance: 0,
            nonce: 2,
            as_of_height: 90,
        })
    );
}

#[tokio::test]
async fn should_take_the_addresses_of_a_replayed_changeset() {
    let (wallet, _persister) = registered_wallet().await;
    let platform = wallet.platform();
    let addresses = platform.p2pqkh_addresses();
    let proven = AddressFunds {
        balance: 1_234,
        nonce: 0,
        as_of_height: 60,
    };
    let branch_of_another_type = P2pqkhAddressBranch::new(0, KeyType::SLH_DSA_SHA2_128S);

    wallet
        .apply(PlatformWalletChangeSet {
            platform_addresses: Some(crate::changeset::PlatformAddressChangeSet {
                p2pqkh_addresses: vec![
                    P2pqkhAddressEntry {
                        wallet_id: wallet.wallet_id(),
                        slot: addresses[1].slot,
                        hash: addresses[1].hash,
                        funds: Some(proven),
                        used: true,
                    },
                    P2pqkhAddressEntry {
                        wallet_id: wallet.wallet_id(),
                        slot: branch_of_another_type.slot(0),
                        hash: [0x51; 32],
                        funds: None,
                        used: false,
                    },
                    P2pqkhAddressEntry {
                        wallet_id: [0xEE; 32],
                        slot: branch_of_another_type.slot(1),
                        hash: [0x52; 32],
                        funds: None,
                        used: false,
                    },
                    P2pqkhAddressEntry {
                        wallet_id: wallet.wallet_id(),
                        slot: addresses[0].slot,
                        hash: [0x53; 32],
                        funds: Some(proven),
                        used: true,
                    },
                ],
                ..Default::default()
            }),
            ..Default::default()
        })
        .await
        .unwrap();

    let held = platform.p2pqkh_addresses();
    assert_eq!(held.len(), addresses.len() + 1);
    assert_eq!(held[1].funds, Some(proven));
    assert!(held[1].used);
    assert!(platform.holds_p2pqkh_address(&PlatformAddress::P2pqkh([0x51; 32])));
    assert!(!platform.holds_p2pqkh_address(&PlatformAddress::P2pqkh([0x52; 32])));
    assert!(!platform.holds_p2pqkh_address(&PlatformAddress::P2pqkh([0x53; 32])));
    assert_eq!(held[0].hash, addresses[0].hash);
}

#[tokio::test]
async fn should_not_hold_derived_addresses_the_store_refused() {
    let (wallet, persister) = registered_wallet().await;
    let platform = wallet.platform();
    let slh_dsa = KeyType::SLH_DSA_SHA2_128S;
    let before = platform.p2pqkh_addresses();
    persister.take();

    persister.refuse_stores(true);
    assert_matches!(
        platform.derive_p2pqkh_addresses(&seed(), slh_dsa).await,
        Err(PlatformWalletError::PersisterStore(_))
    );
    assert_eq!(platform.p2pqkh_addresses(), before);
    assert_matches!(
        platform.p2pqkh_receive_address(0, slh_dsa).await,
        Err(PlatformWalletError::AddressNotFound(_))
    );

    persister.refuse_stores(false);
    let derived = platform
        .derive_p2pqkh_addresses(&seed(), slh_dsa)
        .await
        .unwrap();
    assert!(!derived.is_empty());
    assert_eq!(persister.take().len(), derived.len());
    assert!(platform.p2pqkh_receive_address(0, slh_dsa).await.is_ok());
}

#[tokio::test]
async fn should_forget_proven_states_on_a_reset_and_keep_the_addresses() {
    let (wallet, _persister) = registered_wallet().await;
    let platform = wallet.platform();
    let addresses = platform.p2pqkh_addresses();
    platform
        .reconcile_address_infos(&holds(addresses[0].address(), 10, 0), 500, "test")
        .await;
    assert_eq!(platform.p2pqkh_balance().proven, 10);
    assert_eq!(platform.total_credits().await, 10);

    platform.reset_sync_state().await.unwrap();

    let after = platform.p2pqkh_addresses();
    assert_eq!(
        after.iter().map(|r| r.hash).collect::<Vec<_>>(),
        addresses.iter().map(|r| r.hash).collect::<Vec<_>>()
    );
    assert!(after.iter().all(|record| record.balance().is_none()));
    assert_eq!(platform.p2pqkh_balance().proven, 0);
    assert_eq!(platform.p2pqkh_balance().unproven_addresses, after.len());
    assert_eq!(platform.total_credits().await, 0);
    assert!(after[0].used);
    assert_ne!(
        platform
            .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
            .await
            .unwrap(),
        addresses[0].address()
    );

    platform
        .reconcile_address_infos(&holds(addresses[0].address(), 3, 0), 20, "test")
        .await;
    assert_eq!(platform.p2pqkh_balance().proven, 3);
}

async fn funded_wallet_on<P: PlatformWalletPersistence + 'static>(
    persister: P,
) -> (Arc<PlatformWallet>, Arc<P>) {
    let sdk = dash_sdk::Sdk::new_mock();
    let (wallet, persister) = registered_wallet_on_backend(sdk, persister).await;
    let platform = wallet.platform();
    let address = platform.p2pqkh_addresses()[0].address();
    platform
        .reconcile_address_infos(&holds(address, 10, 0), 500, "test")
        .await;
    platform.restore_sync_state(500, 1_700_000_000, 490).await;
    assert_eq!(platform.p2pqkh_balance().proven, 10);
    assert_eq!(platform.sync_watermark().await, Some(490));
    (wallet, persister)
}

#[tokio::test]
async fn should_reset_in_memory_alone_on_a_backend_that_keeps_the_default() {
    let (wallet, persister) = funded_wallet_on(RecordingPersister::default()).await;
    let platform = wallet.platform();
    let calls = persister.calls.load(Ordering::SeqCst);
    persister.refuse_stores(true);
    persister.refuse_flushes(true);

    platform.reset_sync_state().await.unwrap();

    assert_eq!(persister.calls.load(Ordering::SeqCst), calls);
    assert_eq!(platform.p2pqkh_balance().proven, 0);
    assert_eq!(platform.total_credits().await, 0);
    assert_eq!(platform.sync_watermark().await, None);
}

#[tokio::test]
async fn should_scan_every_address_again_and_keep_the_balances_on_a_restarted_scan() {
    let (wallet, persister) = funded_wallet_on(RecordingPersister::default()).await;
    let platform = wallet.platform();

    persister.refuse_stores(true);
    assert_matches!(
        platform.restart_scan().await,
        Err(PlatformWalletError::PersisterStore(_))
    );
    assert_eq!(platform.sync_watermark().await, Some(490));

    persister.refuse_stores(false);
    platform.restart_scan().await.unwrap();
    assert_eq!(platform.sync_watermark().await, None);
    assert_eq!(platform.p2pqkh_balance().proven, 10);
    assert_eq!(platform.total_credits().await, 10);
}

#[tokio::test]
async fn should_reset_the_store_first_and_change_nothing_when_it_refuses() {
    let (wallet, persister) = funded_wallet_on(ResettingPersister::default()).await;
    let platform = wallet.platform();

    persister.refusing_resets.store(true, Ordering::SeqCst);
    let refused = platform.reset_sync_state().await.unwrap_err();
    assert_matches!(
            &refused,
            PlatformWalletError::PersisterStore(error)
                if error.kind() == Some(PersistenceErrorKind::Transient));
    assert!(refused.is_retryable());
    assert_eq!(platform.p2pqkh_balance().proven, 10);
    assert_eq!(platform.total_credits().await, 10);
    assert_eq!(platform.sync_watermark().await, Some(490));
    assert!(!persister.log().contains(&"reset"));

    persister.refusing_resets.store(false, Ordering::SeqCst);
    platform.reset_sync_state().await.unwrap();
    assert_eq!(persister.log().last(), Some(&"reset"));
    assert_eq!(platform.p2pqkh_balance().proven, 0);
    assert_eq!(platform.total_credits().await, 0);
    assert_eq!(platform.sync_watermark().await, None);
}

#[tokio::test]
async fn should_reset_only_after_a_pass_in_flight_has_stored_its_rows() {
    let (wallet, persister) = funded_wallet_on(ResettingPersister::default()).await;
    let wallet_id = wallet.wallet_id();
    let writes_before = persister.log().len();

    let pass = wallet.platform().provider.write().await;
    let resetting = {
        let wallet = Arc::clone(&wallet);
        tokio::spawn(async move { wallet.platform().reset_sync_state().await })
    };
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    assert!(!resetting.is_finished());
    assert!(!persister.log().contains(&"reset"));

    persister
        .store(
            wallet_id,
            PlatformAddressChangeSet {
                sync_height: Some(600),
                ..Default::default()
            }
            .into(),
        )
        .unwrap();
    drop(pass);

    resetting.await.unwrap().unwrap();
    assert_eq!(persister.log()[writes_before..], ["write", "reset"]);
    assert_eq!(wallet.platform().total_credits().await, 0);
    assert_eq!(wallet.platform().sync_watermark().await, None);
}

#[tokio::test]
async fn should_take_no_handed_in_address_on_a_backend_that_does_not_store_them() {
    let (wallet, _persister) = registered_wallet_on(RecordingPersister {
        forgets_p2pqkh_addresses: true,
        ..Default::default()
    })
    .await;
    let platform = wallet.platform();
    let slot = branch().slot(0);

    wallet
        .apply(PlatformWalletChangeSet {
            platform_addresses: Some(crate::changeset::PlatformAddressChangeSet {
                p2pqkh_addresses: vec![P2pqkhAddressEntry {
                    wallet_id: wallet.wallet_id(),
                    slot,
                    hash: [0x61; 32],
                    funds: None,
                    used: false,
                }],
                ..Default::default()
            }),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(platform.p2pqkh_addresses().is_empty());

    let mut stored = P2pqkhAddressBook::default();
    assert!(stored.restore(slot, [0x61; 32], None, false));
    platform
        .initialize_from_persisted(PlatformAddressSyncStartState {
            p2pqkh: stored,
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(platform.p2pqkh_addresses().is_empty());
    assert_matches!(
        platform
            .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
            .await,
        Err(PlatformWalletError::AddressNotFound(_))
    );
}

#[tokio::test]
async fn should_not_hold_derived_addresses_that_did_not_reach_the_disk() {
    let (wallet, persister) = registered_wallet().await;
    let platform = wallet.platform();
    let slh_dsa = KeyType::SLH_DSA_SHA2_128S;
    let before = platform.p2pqkh_addresses();

    persister.refuse_flushes(true);
    assert_matches!(
        platform.derive_p2pqkh_addresses(&seed(), slh_dsa).await,
        Err(PlatformWalletError::PersisterFlush(_))
    );
    assert_eq!(platform.p2pqkh_addresses(), before);

    persister.refuse_flushes(false);
    assert!(!platform
        .derive_p2pqkh_addresses(&seed(), slh_dsa)
        .await
        .unwrap()
        .is_empty());
    assert!(platform.p2pqkh_receive_address(0, slh_dsa).await.is_ok());
}

async fn sdk_answering(
    addresses: &[PlatformAddress],
    answer: AddressInfos,
    height: u64,
) -> dash_sdk::Sdk {
    let mut sdk = dash_sdk::Sdk::new_mock();
    let mut mock = sdk.mock();
    mock.set_response_height(height);
    mock.expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(
        addresses.iter().copied().collect::<BTreeSet<_>>(),
        Some(answer),
    )
    .await
    .unwrap();
    drop(mock);
    sdk
}

fn stored_book(stored: &[P2pqkhAddressEntry]) -> P2pqkhAddressBook {
    let mut book = P2pqkhAddressBook::default();
    for entry in stored {
        book.restore(entry.slot, entry.hash, entry.funds, entry.used);
    }
    book
}

#[tokio::test]
async fn should_show_and_store_a_funded_balance_again_once_the_host_asks_for_the_address() {
    let (wallet, persister) = registered_wallet().await;
    let platform = wallet.platform();
    let funded = platform.p2pqkh_addresses()[0].address();
    persister.take();

    let (_, stored) = platform
        .reconcile_address_infos_with_persistence(&holds(funded, 10, 0), 5, "funding")
        .await;
    assert!(stored);
    persister.refuse_stores(true);
    let (_, stored) = platform
        .reconcile_address_infos_with_persistence(&holds(funded, 25, 0), 9, "funding")
        .await;
    assert!(!stored);
    assert_eq!(platform.p2pqkh_balance().proven, 25);
    assert_eq!(platform.p2pqkh_addresses_awaiting_storage(), vec![funded]);

    let on_disk = persister.take();
    let sdk = sdk_answering(&[funded], holds(funded, 25, 0), 12).await;
    let (wallet, persister) = registered_wallet_with(sdk, RecordingPersister::default()).await;
    let platform = wallet.platform();
    platform
        .initialize_from_persisted(PlatformAddressSyncStartState {
            p2pqkh: stored_book(&on_disk),
            ..Default::default()
        })
        .await
        .unwrap();
    persister.take();
    assert_eq!(platform.p2pqkh_balance().proven, 10);

    let recorded = platform.refresh_p2pqkh_addresses([funded]).await.unwrap();

    let proven = AddressFunds {
        balance: 25,
        nonce: 0,
        as_of_height: 12,
    };
    assert_eq!(platform.p2pqkh_addresses()[0].funds, Some(proven));
    assert_eq!(platform.p2pqkh_balance().proven, 25);
    assert_eq!(platform.total_credits().await, 25);
    let stored = persister.take();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].funds, Some(proven));
    assert_eq!(recorded.p2pqkh_addresses, stored);
}

#[tokio::test]
async fn should_write_a_proven_state_that_missed_the_store_with_the_next_write() {
    let (wallet, persister) = registered_wallet().await;
    let platform = wallet.platform();
    let addresses = platform.p2pqkh_addresses();
    let (missed, next) = (addresses[0].address(), addresses[1].address());
    persister.take();

    persister.refuse_stores(true);
    platform
        .reconcile_address_infos(&holds(missed, 25, 0), 9, "a transfer")
        .await;
    assert!(persister.take().is_empty());
    assert_eq!(platform.p2pqkh_addresses_awaiting_storage(), vec![missed]);

    persister.refuse_stores(false);
    platform
        .reconcile_address_infos(&holds(next, 5, 0), 10, "another transfer")
        .await;

    let stored = persister.take();
    let row_of = |address: PlatformAddress| {
        stored
            .iter()
            .find(|entry| PlatformAddress::P2pqkh(entry.hash) == address)
            .and_then(|entry| entry.funds)
    };
    assert_eq!(
        row_of(missed),
        Some(AddressFunds {
            balance: 25,
            nonce: 0,
            as_of_height: 9,
        })
    );
    assert_eq!(row_of(next).map(|funds| funds.balance), Some(5));
    assert!(platform.p2pqkh_addresses_awaiting_storage().is_empty());
}

#[tokio::test]
async fn should_write_the_row_of_a_refreshed_address_whose_state_did_not_change() {
    let (wallet, _persister) = registered_wallet().await;
    let funded = wallet.platform().p2pqkh_addresses()[0].address();

    let sdk = sdk_answering(&[funded], holds(funded, 25, 0), 9).await;
    let (wallet, persister) = registered_wallet_with(sdk, RecordingPersister::default()).await;
    let platform = wallet.platform();
    persister.take();
    persister.refuse_stores(true);
    platform
        .reconcile_address_infos(&holds(funded, 25, 0), 9, "a transfer")
        .await;
    assert!(persister.take().is_empty());
    persister.refuse_stores(false);

    platform.refresh_p2pqkh_addresses([funded]).await.unwrap();

    let stored = persister.take();
    assert_eq!(stored.len(), 1);
    assert_eq!(
        stored[0].funds,
        Some(AddressFunds {
            balance: 25,
            nonce: 0,
            as_of_height: 9,
        })
    );
    assert!(platform.p2pqkh_addresses_awaiting_storage().is_empty());
}

#[tokio::test]
async fn should_refuse_to_look_up_an_address_the_wallet_does_not_hold() {
    let (wallet, persister) = registered_wallet().await;
    let platform = wallet.platform();
    let own = platform.p2pqkh_addresses()[0].address();
    persister.take();

    for foreign in [
        PlatformAddress::P2pqkh([0xEE; 32]),
        PlatformAddress::P2pkh([0xEE; 20]),
    ] {
        let error = platform
            .refresh_p2pqkh_addresses([own, foreign])
            .await
            .unwrap_err();
        assert_matches!(&error, PlatformWalletError::AddressOperation(message)
                if message.contains("no address was looked up"));
    }
    assert!(persister.take().is_empty());
    assert_eq!(platform.p2pqkh_balance().proven, 0);

    let recorded = platform.refresh_p2pqkh_addresses([]).await.unwrap();
    assert!(crate::changeset::Merge::is_empty(&recorded));
}

#[tokio::test]
async fn should_leave_nothing_awaiting_storage_when_a_lookup_fails() {
    let (wallet, persister) = registered_wallet().await;
    let platform = wallet.platform();
    let own = platform.p2pqkh_addresses()[0].address();
    persister.take();

    let error = platform.refresh_p2pqkh_addresses([own]).await.unwrap_err();
    assert_matches!(error, PlatformWalletError::Sdk(_));
    assert!(platform.p2pqkh_addresses_awaiting_storage().is_empty());
    assert!(persister.take().is_empty());
}

#[tokio::test]
async fn should_report_a_looked_up_balance_that_could_not_be_stored() {
    let sdk = dash_sdk::Sdk::new_mock();
    let (wallet, _persister) = registered_wallet_with(sdk, RecordingPersister::default()).await;
    let funded = wallet.platform().p2pqkh_addresses()[0].address();

    let sdk = sdk_answering(&[funded], holds(funded, 25, 0), 12).await;
    let (wallet, persister) = registered_wallet_with(sdk, RecordingPersister::default()).await;
    let platform = wallet.platform();
    persister.refuse_stores(true);

    let error = platform
        .refresh_p2pqkh_addresses([funded])
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::Persistence(_));
    assert_eq!(platform.p2pqkh_balance().proven, 25);
}

/// The protocol version before the one `P2pqkh` addresses exist from, and that version.
fn before_and_since() -> (u32, u32) {
    let since = p2pqkh_addresses_since();
    (since - 1, since)
}

/// The wallet uses its `P2pqkh` addresses where the network has the address type and its SDK
/// can build what names one, and nowhere else: not on a network a verified answer shows below
/// the type's version, whatever the SDK's own version, and not on an SDK pinned below it,
/// whatever the network runs. An SDK that was shown nothing is not told the type is missing.
#[tokio::test]
async fn should_use_its_p2pqkh_addresses_only_from_the_protocol_version_that_has_them() {
    let (before, since) = before_and_since();
    let pinned_before_on_network_at_since = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(PlatformVersion::get(before).expect("the version before the addresses"))
        .build()
        .expect("mock sdk");
    pinned_before_on_network_at_since
        .mock_verified_protocol_version(since)
        .expect("a mock SDK takes a verified version");

    let cases = [
        (
            "a cold SDK on a network before the type",
            cold_mock_sdk_on_network_at(before),
            false,
        ),
        (
            "an SDK pinned at the latest version on a network before the type",
            pinned_mock_sdk_on_network_at(before),
            false,
        ),
        (
            "an SDK pinned before the type on a network that has it",
            pinned_before_on_network_at_since,
            false,
        ),
        (
            "a cold SDK on a network that has the type",
            cold_mock_sdk_on_network_at(since),
            true,
        ),
        (
            "an SDK that was shown no version",
            dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"),
            true,
        ),
    ];
    for (case, sdk, active) in cases {
        let (wallet, _persister) = registered_wallet_with(sdk, RecordingPersister::default()).await;
        assert_eq!(
            wallet
                .platform()
                .p2pqkh_addresses_active()
                .await
                .expect("a mock answers"),
            active,
            "{case}"
        );
    }
}

/// On a network that does not have the address type yet, the wallet holds the addresses it
/// derived at registration and offers none of them to receive at: credits sent to one could
/// not arrive. Once a verified answer shows the network at the type's version the same
/// wallet offers its first address, with no seed and nothing derived in between.
#[tokio::test]
async fn should_offer_no_p2pqkh_receive_address_until_the_network_has_the_address_type() {
    let (before, since) = before_and_since();
    let (wallet, _persister) = registered_wallet_with(
        cold_mock_sdk_on_network_at(before),
        RecordingPersister::default(),
    )
    .await;
    let platform = wallet.platform();
    let held = platform.p2pqkh_addresses();
    assert!(!held.is_empty(), "derived at registration, and dormant");

    let refusal = platform
        .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
        .await
        .expect_err("no address is offered");
    // Told apart from a wallet that holds no unused address (`AddressNotFound`), which
    // deriving more lifts: this one lifts when the network reaches the version.
    assert!(
        matches!(
            &refusal,
            PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive {
                required,
                pinned: false,
                ..
            }) if *required == since
        ),
        "{refusal:?}"
    );

    platform
        .sdk
        .mock_verified_protocol_version(since)
        .expect("a mock SDK takes a verified version");
    assert_eq!(
        platform
            .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
            .await
            .expect("a receive address"),
        held[0].address()
    );
}

/// A node of a network without the address type refuses a lookup that names a `P2pqkh`
/// address, so the wallet sends none: the refusal is the wallet's own, not the answer of an
/// SDK that was asked (the mock SDK here answers no lookup).
#[tokio::test]
async fn should_look_up_no_p2pqkh_address_until_the_network_has_the_address_type() {
    let (before, _) = before_and_since();
    let (wallet, _persister) = registered_wallet_with(
        cold_mock_sdk_on_network_at(before),
        RecordingPersister::default(),
    )
    .await;
    let platform = wallet.platform();
    let first = platform.p2pqkh_addresses()[0].address();

    let refusal = platform
        .refresh_p2pqkh_addresses([first])
        .await
        .expect_err("no address is looked up");
    assert!(
        matches!(
            refusal,
            PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive { .. })
        ),
        "{refusal:?}"
    );
    assert!(platform.p2pqkh_addresses_awaiting_storage().is_empty());

    // With no address to look up there is nothing to refuse, and nothing is asked.
    let nothing = platform
        .refresh_p2pqkh_addresses([])
        .await
        .expect("no address, no question");
    assert!(nothing.p2pqkh_addresses.is_empty());
}

/// A handle kept past the wallet's removal is told that the wallet is gone, also on a
/// network without the address type: not that the type is missing there.
#[tokio::test]
async fn should_tell_a_removed_wallet_it_is_gone_before_asking_whether_the_network_has_the_type() {
    let (before, _) = before_and_since();
    let sdk = Arc::new(cold_mock_sdk_on_network_at(before));
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::new(RecordingPersister::default()),
        event_handler,
    ));
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed(),
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("the wallet registers");
    let kept = wallet.platform().clone();
    assert!(matches!(
        kept.p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
            .await,
        Err(PlatformWalletError::Sdk(
            dash_sdk::Error::ProtocolVersionNotActive { .. }
        ))
    ));

    manager
        .remove_wallet(&wallet.wallet_id())
        .await
        .expect("the wallet is removed");
    assert!(matches!(
        kept.p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
            .await,
        Err(PlatformWalletError::WalletNotFound(_))
    ));
}

/// Holding the addresses does not wait for the network: a wallet on a network without the
/// address type derives them at registration and from its seed, and stores them, so that it
/// needs no seed on the day the network has the type.
#[tokio::test]
async fn should_derive_and_store_p2pqkh_addresses_before_the_network_has_the_address_type() {
    let (before, _) = before_and_since();
    let (wallet, persister) = registered_wallet_with(
        cold_mock_sdk_on_network_at(before),
        RecordingPersister::default(),
    )
    .await;
    let platform = wallet.platform();
    assert!(!platform
        .p2pqkh_addresses_active()
        .await
        .expect("a mock answers"));

    let at_registration = platform.p2pqkh_addresses().len();
    assert!(at_registration > 0);
    assert_eq!(persister.take().len(), at_registration);
    assert_eq!(
        platform
            .p2pqkh_addresses_to_derive(DEFAULT_P2PQKH_KEY_TYPE)
            .await
            .expect("the wallet is registered"),
        0
    );

    let slh_dsa = dpp::identity::KeyType::SLH_DSA_SHA2_128S;
    let lacking = platform
        .p2pqkh_addresses_to_derive(slh_dsa)
        .await
        .expect("the wallet is registered");
    assert!(lacking > 0);
    let derived = platform
        .derive_p2pqkh_addresses(&seed(), slh_dsa)
        .await
        .expect("the wallet's own seed");
    assert_eq!(derived.len(), lacking);
    assert_eq!(persister.take().len(), lacking);
    assert_eq!(platform.p2pqkh_addresses().len(), at_registration + lacking);
}

#[test]
fn should_not_refresh_p2pqkh_addresses_on_its_own() {
    for (file, source) in [
        (
            "platform_addresses/fund_from_asset_lock.rs",
            include_str!("../fund_from_asset_lock.rs"),
        ),
        (
            "platform_addresses/provider.rs",
            include_str!("../provider.rs"),
        ),
        ("platform_addresses/sync.rs", include_str!("../sync.rs")),
        (
            "platform_addresses/transfer.rs",
            include_str!("../transfer.rs"),
        ),
        ("platform_addresses/wallet.rs", include_str!("../wallet.rs")),
        (
            "platform_addresses/withdrawal.rs",
            include_str!("../withdrawal.rs"),
        ),
        (
            "asset_lock/orchestration.rs",
            include_str!("../../asset_lock/orchestration.rs"),
        ),
        (
            "manager/platform_address_sync.rs",
            include_str!("../../../manager/platform_address_sync.rs"),
        ),
        (
            "manager/wallet_lifecycle.rs",
            include_str!("../../../manager/wallet_lifecycle.rs"),
        ),
    ] {
        assert!(
            !source.contains("refresh_p2pqkh_addresses("),
            "{file} calls refresh_p2pqkh_addresses"
        );
    }
}
