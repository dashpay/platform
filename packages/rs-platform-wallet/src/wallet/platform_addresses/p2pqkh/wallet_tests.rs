//! The `P2pqkh` addresses of a wallet registered with the manager: derived while it holds its
//! seed, held and stored once it does not, proven by a transition's proof, and topped up when
//! the seed is handed in again.

use std::sync::{Arc, Mutex};

use dash_sdk::platform::address_sync::{AddressFunds, AddressProvider};
use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dpp::address_funds::PlatformAddress;
use dpp::identity::signer::Signer;
use dpp::version::PlatformVersion;
use key_wallet::mnemonic::Mnemonic;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Network;
use zeroize::Zeroizing;

use super::book::{P2pqkhAddressBook, P2pqkhAddressEntry, P2PQKH_GAP_LIMIT};
use super::derivation::{P2pqkhAddressBranch, DEFAULT_P2PQKH_KEY_TYPE};
use super::sync::{P2pqkhSyncSnapshot, UnifiedAddressProvider, UnifiedAddressTag};
use crate::changeset::{
    ClientStartState, PersistenceError, PlatformAddressSyncStartState, PlatformWalletChangeSet,
    PlatformWalletPersistence,
};
use crate::error::PlatformWalletError;
use crate::events::{EventHandler, PlatformEventHandler};
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;
use crate::PlatformWalletManager;

// key-wallet's `derivation_hardened` test mnemonic
const MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

/// The first testnet ML-DSA-65 address of [`MNEMONIC`], as dpp pins it
/// (`address_funds::hardened_derivation::tests::should_keep_the_first_address_of_a_mnemonic`).
const FIRST_ADDRESS: &str = "d95bdf5e780ea9607d2ca93bdeb74b348c2dd029117f45ae91e44476db446d45";

/// Records the `P2pqkh` entries of every store round.
#[derive(Default)]
struct RecordingPersister {
    p2pqkh: Mutex<Vec<P2pqkhAddressEntry>>,
}

impl RecordingPersister {
    fn take(&self) -> Vec<P2pqkhAddressEntry> {
        std::mem::take(&mut *self.p2pqkh.lock().expect("lock"))
    }
}

impl PlatformWalletPersistence for RecordingPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if let Some(addresses) = changeset.platform_addresses {
            self.p2pqkh
                .lock()
                .expect("lock")
                .extend(addresses.p2pqkh_addresses);
        }
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

struct NoopEventHandler;
impl EventHandler for NoopEventHandler {}
impl PlatformEventHandler for NoopEventHandler {}

fn seed() -> Zeroizing<[u8; 64]> {
    Mnemonic::from_phrase(MNEMONIC)
        .expect("valid mnemonic")
        .to_seed("")
}

fn branch() -> P2pqkhAddressBranch {
    P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE)
}

/// A testnet wallet of [`MNEMONIC`] registered with a manager on a mock SDK, and the persister
/// that records what it stores.
async fn registered_wallet() -> (Arc<PlatformWallet>, Arc<RecordingPersister>) {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let persister = Arc::new(RecordingPersister::default());
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&persister),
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
    (wallet, persister)
}

/// A proof's statement that `address` holds `balance` at `nonce`.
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

    // The wallet keeps no seed once registered, and holds its addresses all the same.
    let (seedless, accounts) = {
        let wm = wallet.wallet_manager().read().await;
        let core = wm.get_wallet(&wallet.wallet_id()).expect("the wallet");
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

    // The receive address needs no seed, and nothing is left to derive.
    let receive = platform
        .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
        .expect("a receive address");
    assert_eq!(receive, addresses[0].address());
    assert!(platform.holds_p2pqkh_address(&receive));
    assert_eq!(
        platform
            .p2pqkh_addresses_to_derive(DEFAULT_P2PQKH_KEY_TYPE)
            .await
            .expect("the wallet is registered"),
        0
    );

    // Registration stored every one of them, with no proven state.
    let stored = persister.take();
    assert_eq!(stored.len(), addresses.len());
    assert!(stored
        .iter()
        .all(|entry| entry.wallet_id == wallet.wallet_id() && entry.funds.is_none()));
    assert_eq!(stored[0].hash, addresses[0].hash);
}

#[tokio::test]
async fn should_refuse_to_derive_from_the_seed_of_another_wallet() {
    let (wallet, persister) = registered_wallet().await;
    let platform = wallet.platform();
    let before = platform.p2pqkh_addresses();
    persister.take();

    let mut other = *seed();
    other[0] ^= 1;
    assert!(matches!(
        platform
            .derive_p2pqkh_addresses(&other, DEFAULT_P2PQKH_KEY_TYPE)
            .await,
        Err(PlatformWalletError::SeedMismatch { .. })
    ));
    // Also for a key type the wallet holds no address of yet, where every address would be
    // new.
    assert!(matches!(
        platform
            .derive_p2pqkh_addresses(&other, dpp::identity::KeyType::SLH_DSA_SHA2_128S)
            .await,
        Err(PlatformWalletError::SeedMismatch { .. })
    ));
    assert_eq!(platform.p2pqkh_addresses(), before);
    assert!(persister.take().is_empty());
}

#[tokio::test]
async fn should_refuse_a_key_type_an_address_may_not_use() {
    let (wallet, _persister) = registered_wallet().await;
    assert!(matches!(
        wallet
            .platform()
            .derive_p2pqkh_addresses(&seed(), dpp::identity::KeyType::ECDSA_SECP256K1)
            .await,
        Err(PlatformWalletError::KeyDerivation(_))
    ));
}

#[tokio::test]
async fn should_record_what_a_transition_proves_and_derive_past_a_used_address() {
    let (wallet, persister) = registered_wallet().await;
    let platform = wallet.platform();
    let addresses = platform.p2pqkh_addresses();
    persister.take();

    // A transition credits the wallet's address at index 3.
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
    assert_eq!(platform.p2pqkh_total_credits(), 50_000);
    assert_eq!(platform.p2pqkh_addresses()[3].funds, Some(proven));

    // A proof of an earlier height does not undo it.
    let changeset = platform
        .reconcile_address_infos(&holds(credited.address(), 1, 0), 90, "test")
        .await;
    assert!(changeset.p2pqkh_addresses.is_empty());
    assert_eq!(platform.p2pqkh_total_credits(), 50_000);
    // An address of another wallet in a proof changes nothing.
    let changeset = platform
        .reconcile_address_infos(&holds(PlatformAddress::P2pqkh([9; 32]), 7, 0), 101, "test")
        .await;
    assert!(changeset.p2pqkh_addresses.is_empty());
    assert!(persister.take().is_empty());

    // The branch now wants the gap past index 3, which takes the seed.
    assert_eq!(
        platform
            .p2pqkh_addresses_to_derive(DEFAULT_P2PQKH_KEY_TYPE)
            .await
            .expect("the wallet is registered"),
        4
    );
    let derived = platform
        .derive_p2pqkh_addresses(&seed(), DEFAULT_P2PQKH_KEY_TYPE)
        .await
        .expect("the wallet's own seed");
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

    // Nothing is left to derive, and deriving again stores nothing.
    assert!(platform
        .derive_p2pqkh_addresses(&seed(), DEFAULT_P2PQKH_KEY_TYPE)
        .await
        .expect("the wallet's own seed")
        .is_empty());
    assert!(persister.take().is_empty());
    // The used address is no longer offered, the lowest unused one is.
    assert_eq!(
        platform
            .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
            .expect("a receive address"),
        addresses[0].address()
    );
}

#[tokio::test]
async fn should_derive_a_branch_of_another_key_type_on_request() {
    let (wallet, _persister) = registered_wallet().await;
    let platform = wallet.platform();
    let slh_dsa = dpp::identity::KeyType::SLH_DSA_SHA2_128S;
    assert!(matches!(
        platform.p2pqkh_receive_address(0, slh_dsa),
        Err(PlatformWalletError::AddressNotFound(_))
    ));

    let before = platform.p2pqkh_addresses().len();
    let derived = platform
        .derive_p2pqkh_addresses(&seed(), slh_dsa)
        .await
        .expect("the wallet's own seed");
    assert!(!derived.is_empty());
    assert!(derived
        .iter()
        .all(|record| record.slot.branch.key_type == slh_dsa));
    assert_eq!(platform.p2pqkh_addresses().len(), before + derived.len());
    // The same index under another key type is another address.
    assert_ne!(
        platform
            .p2pqkh_receive_address(0, slh_dsa)
            .expect("a receive address"),
        platform
            .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
            .expect("a receive address")
    );
}

#[tokio::test]
async fn should_build_a_signer_for_its_addresses_from_its_own_seed_only() {
    let (wallet, _persister) = registered_wallet().await;
    let platform = wallet.platform();
    let addresses = platform.p2pqkh_addresses();

    let mut other = *seed();
    other[0] ^= 1;
    assert!(matches!(
        platform.p2pqkh_signer(&other).await,
        Err(PlatformWalletError::SeedMismatch { .. })
    ));

    let signer = platform
        .p2pqkh_signer(&seed())
        .await
        .expect("the wallet's own seed");
    let data = b"signable bytes";
    for record in [addresses[0], addresses[19]] {
        let address = record.address();
        assert!(signer.can_sign_with(&address));
        let witness = signer
            .sign_create_witness(&address, data)
            .await
            .expect("signs");
        address
            .verify_bytes_against_witness(&witness, None, data, PlatformVersion::latest())
            .expect("the witness verifies for the wallet's address");
    }
    // It holds no key for an address the wallet does not hold.
    assert!(!signer.can_sign_with(&PlatformAddress::P2pqkh([9; 32])));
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
    assert!(stored.restore(addresses[2].slot, addresses[2].hash, Some(proven)));
    // A stored row that disagrees with what the seed derived is left out.
    assert!(stored.restore(addresses[5].slot, [0xEE; 32], Some(proven)));
    platform
        .initialize_from_persisted(PlatformAddressSyncStartState {
            p2pqkh: stored,
            ..Default::default()
        })
        .await
        .expect("restores");

    let restored = platform.p2pqkh_addresses();
    assert_eq!(restored.len(), addresses.len());
    assert_eq!(restored[2].funds, Some(proven));
    assert_eq!(restored[5].hash, addresses[5].hash);
    assert_eq!(restored[5].funds, None);
    assert_eq!(platform.p2pqkh_total_credits(), 9_000);
}

#[tokio::test]
async fn should_forget_proven_states_on_a_reset_and_keep_the_addresses() {
    let (wallet, _persister) = registered_wallet().await;
    let platform = wallet.platform();
    let addresses = platform.p2pqkh_addresses();
    platform
        .reconcile_address_infos(&holds(addresses[0].address(), 10, 0), 5, "test")
        .await;
    assert_eq!(platform.p2pqkh_total_credits(), 10);

    platform.reset_sync_state().await;
    assert_eq!(platform.p2pqkh_addresses(), addresses);
    assert_eq!(platform.p2pqkh_total_credits(), 0);
}

/// One sync pass offers the wallet's `P2pkh` and `P2pqkh` addresses together, each under the
/// tag of its own kind, and the proven `P2pqkh` states as base balances.
#[tokio::test]
async fn should_offer_both_kinds_of_addresses_to_one_sync_pass() {
    let (wallet, _persister) = registered_wallet().await;
    let platform = wallet.platform();
    let addresses = platform.p2pqkh_addresses();
    platform
        .reconcile_address_infos(&holds(addresses[1].address(), 10, 0), 5, "test")
        .await;

    let snapshot = P2pqkhSyncSnapshot::of(&platform.p2pqkh_book());
    assert!(snapshot.has_unproven());
    let mut guard = platform.provider.write().await;
    let provider = guard.as_mut().expect("registration builds the provider");
    provider.prepare_for_sync().await.expect("prepares");
    let p2pkh_pending = provider.pending_addresses().count();
    assert!(p2pkh_pending > 0);

    let unified = UnifiedAddressProvider {
        p2pkh: provider,
        p2pqkh: &snapshot,
    };
    assert!(unified.has_pending());
    let pending: Vec<_> = unified.pending_addresses().collect();
    assert_eq!(pending.len(), p2pkh_pending + addresses.len());
    for (tag, address) in &pending {
        match (tag, address) {
            (UnifiedAddressTag::P2pkh(_), PlatformAddress::P2pkh(_)) => {}
            (UnifiedAddressTag::P2pqkh(slot), PlatformAddress::P2pqkh(hash)) => {
                assert_eq!(platform.p2pqkh_book().hash_at(*slot), Some(*hash));
            }
            other => panic!("an address under the tag of another kind: {other:?}"),
        }
    }
    let balances: Vec<_> = unified.current_balances().collect();
    assert_eq!(
        balances,
        vec![(
            UnifiedAddressTag::P2pqkh(addresses[1].slot),
            addresses[1].address(),
            AddressFunds {
                balance: 10,
                nonce: 0,
                as_of_height: 5,
            },
        )]
    );
}
