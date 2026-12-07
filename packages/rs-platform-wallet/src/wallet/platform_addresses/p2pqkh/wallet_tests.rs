//! The `P2pqkh` addresses of a wallet registered with the manager: derived while it holds its
//! seed, held and stored once it does not, proven by a transition's proof, and topped up when
//! the seed is handed in again.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use dash_sdk::platform::address_sync::{AddressFunds, AddressProvider};
use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dpp::address_funds::PlatformAddress;
use dpp::identity::signer::Signer;
use dpp::version::PlatformVersion;
use key_wallet::bip32::ChildIndex;
use key_wallet::mnemonic::Mnemonic;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Network;
use zeroize::Zeroizing;

use super::book::{P2pqkhAddressBook, P2pqkhAddressEntry, P2PQKH_GAP_LIMIT};
use super::derivation::{P2pqkhAddressBranch, DEFAULT_P2PQKH_KEY_TYPE};
use super::sync::{P2pqkhSyncSnapshot, UnifiedAddressProvider, UnifiedAddressTag};
use crate::changeset::{
    ClientStartState, PersistenceCapabilities, PersistenceError, PlatformAddressSyncStartState,
    PlatformWalletChangeSet, PlatformWalletPersistence,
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
    refusing: AtomicBool,
    refusing_flushes: AtomicBool,
    /// Whether it declares that it stores `P2pqkh` addresses.
    forgets_p2pqkh_addresses: bool,
}

impl RecordingPersister {
    fn take(&self) -> Vec<P2pqkhAddressEntry> {
        std::mem::take(&mut *self.p2pqkh.lock().expect("lock"))
    }

    /// Makes every store fail, or succeed again.
    fn refuse_stores(&self, refuse: bool) {
        self.refusing.store(refuse, Ordering::SeqCst);
    }

    /// Makes every flush fail, or succeed again.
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
        if self.refusing.load(Ordering::SeqCst) {
            return Err(PersistenceError::backend(std::io::Error::other(
                "the store refuses",
            )));
        }
        if let Some(addresses) = changeset.platform_addresses {
            self.p2pqkh
                .lock()
                .expect("lock")
                .extend(addresses.p2pqkh_addresses);
        }
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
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
    registered_wallet_on(RecordingPersister::default()).await
}

/// As [`registered_wallet`], on `persister`.
async fn registered_wallet_on(
    persister: RecordingPersister,
) -> (Arc<PlatformWallet>, Arc<RecordingPersister>) {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let persister = Arc::new(persister);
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

/// A backend that does not declare that it stores `P2pqkh` addresses would take the wallet's
/// changesets and keep none of them, so after a restart the wallet would no longer watch an
/// address it had shown. On such a backend the wallet holds none: none at registration, none
/// from a hand-in of the seed, and so none to receive at.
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
    assert!(matches!(
        platform.p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE),
        Err(PlatformWalletError::AddressNotFound(_))
    ));
    assert!(matches!(
        platform
            .derive_p2pqkh_addresses(&seed(), DEFAULT_P2PQKH_KEY_TYPE)
            .await,
        Err(PlatformWalletError::Persistence(_))
    ));
    // The check a host makes before it goes for the seed says so too.
    assert!(matches!(
        platform
            .p2pqkh_addresses_to_derive(DEFAULT_P2PQKH_KEY_TYPE)
            .await,
        Err(PlatformWalletError::Persistence(_))
    ));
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
    assert_eq!(platform.p2pqkh_balance().proven, 50_000);
    assert!(!platform.p2pqkh_balance().is_complete());
    assert_eq!(platform.p2pqkh_addresses()[3].funds, Some(proven));
    // The wallet-wide total counts it.
    assert_eq!(platform.total_credits().await, 50_000);

    // A proof of an earlier height does not undo it.
    let changeset = platform
        .reconcile_address_infos(&holds(credited.address(), 1, 0), 90, "test")
        .await;
    assert!(changeset.p2pqkh_addresses.is_empty());
    assert_eq!(platform.p2pqkh_balance().proven, 50_000);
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

/// A wallet made with BIP44 accounts only has no platform payment account, so there is no
/// account key to check a seed against. It then takes no seed at all, its own included: not
/// for a signer, which would hold the seed for nothing, and not to derive addresses.
#[tokio::test]
async fn should_take_no_seed_for_a_wallet_without_a_platform_payment_account() {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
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
        .expect("the wallet registers");
    let platform = wallet.platform();
    assert!(platform.p2pqkh_addresses().is_empty());

    let mut other = *seed();
    other[0] ^= 1;
    for candidate in [*seed(), other] {
        assert!(matches!(
            platform.p2pqkh_signer(&candidate).await,
            Err(PlatformWalletError::AccountNotFound(_))
        ));
        assert!(matches!(
            platform
                .derive_p2pqkh_addresses(&candidate, DEFAULT_P2PQKH_KEY_TYPE)
                .await,
            Err(PlatformWalletError::AccountNotFound(_))
        ));
    }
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
    assert!(stored.restore(addresses[2].slot, addresses[2].hash, Some(proven), true));
    // A stored row that disagrees with what the seed derived is left out.
    assert!(stored.restore(addresses[5].slot, [0xEE; 32], Some(proven), true));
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
    assert_eq!(platform.p2pqkh_balance().proven, 9_000);

    // The wallet moves on: the address is spent in full at a later height.
    platform
        .reconcile_address_infos(&holds(addresses[2].address(), 0, 2), 90, "test")
        .await;
    // The same, now older, snapshot read in again rolls nothing back.
    let mut stale = P2pqkhAddressBook::default();
    assert!(stale.restore(addresses[2].slot, addresses[2].hash, Some(proven), true));
    platform
        .initialize_from_persisted(PlatformAddressSyncStartState {
            p2pqkh: stale,
            ..Default::default()
        })
        .await
        .expect("restores");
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

/// A changeset replayed into a wallet hands it its `P2pqkh` addresses and their states, so a
/// wallet rebuilt that way watches them from the replayed cursor on.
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
    let branch_of_another_type =
        P2pqkhAddressBranch::new(0, dpp::identity::KeyType::SLH_DSA_SHA2_128S);

    wallet
        .apply(PlatformWalletChangeSet {
            platform_addresses: Some(crate::changeset::PlatformAddressChangeSet {
                p2pqkh_addresses: vec![
                    // A state for an address the wallet holds.
                    P2pqkhAddressEntry {
                        wallet_id: wallet.wallet_id(),
                        slot: addresses[1].slot,
                        hash: addresses[1].hash,
                        funds: Some(proven),
                        used: true,
                    },
                    // An address the wallet did not hold yet.
                    P2pqkhAddressEntry {
                        wallet_id: wallet.wallet_id(),
                        slot: branch_of_another_type.slot(0),
                        hash: [0x51; 32],
                        funds: None,
                        used: false,
                    },
                    // An entry of another wallet, and one that disagrees with a held slot.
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
        .expect("applies");

    let held = platform.p2pqkh_addresses();
    assert_eq!(held.len(), addresses.len() + 1);
    assert_eq!(held[1].funds, Some(proven));
    assert!(held[1].used);
    assert!(platform.holds_p2pqkh_address(&PlatformAddress::P2pqkh([0x51; 32])));
    assert!(!platform.holds_p2pqkh_address(&PlatformAddress::P2pqkh([0x52; 32])));
    assert!(!platform.holds_p2pqkh_address(&PlatformAddress::P2pqkh([0x53; 32])));
    assert_eq!(held[0].hash, addresses[0].hash);
}

/// The store refuses the addresses a hand-in of the seed derived. The call fails, the wallet
/// holds none of them, and the same call again, once the store takes them, derives and
/// stores them: no address is offered that a restarted wallet would not watch.
#[tokio::test]
async fn should_not_hold_derived_addresses_the_store_refused() {
    let (wallet, persister) = registered_wallet().await;
    let platform = wallet.platform();
    let slh_dsa = dpp::identity::KeyType::SLH_DSA_SHA2_128S;
    let before = platform.p2pqkh_addresses();
    persister.take();

    persister.refuse_stores(true);
    assert!(matches!(
        platform.derive_p2pqkh_addresses(&seed(), slh_dsa).await,
        Err(PlatformWalletError::PersisterStore(_))
    ));
    assert_eq!(platform.p2pqkh_addresses(), before);
    assert!(matches!(
        platform.p2pqkh_receive_address(0, slh_dsa),
        Err(PlatformWalletError::AddressNotFound(_))
    ));

    persister.refuse_stores(false);
    let derived = platform
        .derive_p2pqkh_addresses(&seed(), slh_dsa)
        .await
        .expect("the store takes them now");
    assert!(!derived.is_empty());
    assert_eq!(persister.take().len(), derived.len());
    assert!(platform.p2pqkh_receive_address(0, slh_dsa).is_ok());
}

#[tokio::test]
async fn should_forget_proven_states_on_a_reset_and_keep_the_addresses() {
    let (wallet, _persister) = registered_wallet().await;
    let platform = wallet.platform();
    let addresses = platform.p2pqkh_addresses();
    platform
        .reconcile_address_infos(&holds(addresses[0].address(), 10, 0), 5, "test")
        .await;
    assert_eq!(platform.p2pqkh_balance().proven, 10);

    platform.reset_sync_state().await;
    let after = platform.p2pqkh_addresses();
    assert_eq!(
        after.iter().map(|r| r.hash).collect::<Vec<_>>(),
        addresses.iter().map(|r| r.hash).collect::<Vec<_>>()
    );
    // Nothing is proven any more, which is not the same as holding nothing.
    assert!(after.iter().all(|record| record.balance().is_none()));
    assert_eq!(platform.p2pqkh_balance().proven, 0);
    assert_eq!(platform.p2pqkh_balance().unproven_addresses, after.len());
    // The address that was paid is still known to have been used.
    assert!(after[0].used);
    assert_ne!(
        platform
            .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
            .expect("a receive address"),
        addresses[0].address()
    );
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

    let mut seen_used = BTreeSet::new();
    let mut unified = UnifiedAddressProvider {
        p2pkh: provider,
        p2pqkh: &snapshot,
        p2pqkh_seen_used: &mut seen_used,
        scan_from_checkpoint: true,
    };
    assert!(unified.has_pending());
    // A pass the wallet asks to scan reports no recent-block cursor, so its catch-up starts
    // at the scan's checkpoint.
    assert_eq!(unified.last_known_recent_block_height(), 0);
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

    // A pass tells the provider each state it finds. For a `P2pqkh` address only what the
    // state shows of the address's use is kept: funded by the scan, then emptied by a later
    // change, is an address that was used though it ends the pass at zero.
    let (funded, empty) = (addresses[2], addresses[3]);
    for (record, balance) in [(funded, 500), (funded, 0), (empty, 0)] {
        unified
            .on_address_found(
                UnifiedAddressTag::P2pqkh(record.slot),
                &record.address(),
                AddressFunds {
                    balance,
                    nonce: 0,
                    as_of_height: 9,
                },
            )
            .await;
    }
    assert_eq!(seen_used, BTreeSet::from([funded.hash]));
}

/// Addresses handed in from outside, by a replayed changeset or a restored snapshot, are held
/// by the same rule as the wallet's own: only on a backend that stores them.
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
        .expect("applies");
    assert!(platform.p2pqkh_addresses().is_empty());

    let mut stored = P2pqkhAddressBook::default();
    assert!(stored.restore(slot, [0x61; 32], None, false));
    platform
        .initialize_from_persisted(PlatformAddressSyncStartState {
            p2pqkh: stored,
            ..Default::default()
        })
        .await
        .expect("restores");
    assert!(platform.p2pqkh_addresses().is_empty());
    assert!(matches!(
        platform.p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE),
        Err(PlatformWalletError::AddressNotFound(_))
    ));
}

/// A backend that buffers its writes takes a store and has nothing on disk until a flush. The
/// derived addresses are flushed before the wallet holds them, so when the flush fails the
/// wallet holds none: an address it offered would be gone after a restart.
#[tokio::test]
async fn should_not_hold_derived_addresses_that_did_not_reach_the_disk() {
    let (wallet, persister) = registered_wallet().await;
    let platform = wallet.platform();
    let slh_dsa = dpp::identity::KeyType::SLH_DSA_SHA2_128S;
    let before = platform.p2pqkh_addresses();

    persister.refuse_flushes(true);
    assert!(matches!(
        platform.derive_p2pqkh_addresses(&seed(), slh_dsa).await,
        Err(PlatformWalletError::PersisterFlush(_))
    ));
    assert_eq!(platform.p2pqkh_addresses(), before);

    persister.refuse_flushes(false);
    assert!(!platform
        .derive_p2pqkh_addresses(&seed(), slh_dsa)
        .await
        .expect("stored and flushed")
        .is_empty());
    assert!(platform.p2pqkh_receive_address(0, slh_dsa).is_ok());
}
