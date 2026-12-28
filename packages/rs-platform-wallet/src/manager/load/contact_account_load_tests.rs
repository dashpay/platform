//! A wallet loaded with a contact but without that contact's accounts gets
//! them at the unlock that follows the load, and then sees what the contact
//! pays it (dashpay/platform#7338).

use crate::test_support::prelude::*;

use dashcore::{Block, Transaction};
use key_wallet::bip32::ExtendedPubKey;
use key_wallet::wallet::ManagedWalletInfo;
use key_wallet::Seed;
use key_wallet::Wallet;
use key_wallet_manager::WalletInterface;

use crate::changeset::{
    ClientWalletStartState, IdentityManagerStartState, PendingContactCryptoKind,
};
use crate::test_support::block_rescan::{process_block_once, transaction_paying};
use crate::test_support::{NoopTestEventHandler, RecordingPersister};
use crate::wallet::identity::network::SeedCryptoProvider;
use crate::wallet::identity::{
    derive_contact_payment_address, derive_contact_xpub, ContactRequest, EstablishedContact,
    ManagedIdentity, PaymentDirection,
};

const REQUEST_HEIGHT: u32 = 200;
const SYNCED_HEIGHT: u32 = 1_000;
const PAID: u64 = 100_000;

fn owner() -> Identifier {
    identifier(0xAA)
}

fn contact() -> Identifier {
    identifier(0xBB)
}

fn seed() -> [u8; 64] {
    let phrase = "abandon abandon abandon abandon abandon abandon abandon abandon abandon \
                  abandon abandon about";
    *Mnemonic::from_phrase(phrase).unwrap().to_seed("")
}

fn receiving_xpub() -> ExtendedPubKey {
    let wallet = Wallet::from_seed(
        Seed::new(seed()),
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .unwrap();
    derive_contact_xpub(&wallet, Network::Testnet, 0, &owner(), &contact())
        .unwrap()
        .xpub
}

fn receiving_account() -> AccountType {
    AccountType::DashpayReceivingFunds {
        index: ChildIndex::ZERO,
        user_identity_id: owner().to_buffer(),
        friend_identity_id: contact().to_buffer(),
    }
}

fn external_account() -> AccountType {
    AccountType::DashpayExternalAccount {
        index: ChildIndex::ZERO,
        user_identity_id: owner().to_buffer(),
        friend_identity_id: contact().to_buffer(),
    }
}

fn sent_request() -> ContactRequest {
    fixtures::request(owner(), contact(), REQUEST_HEIGHT, 1)
}

fn established(managed: &mut ManagedIdentity) {
    let received = fixtures::request(contact(), owner(), REQUEST_HEIGHT, 2);
    managed.apply_established_contact(EstablishedContact::new(contact(), sent_request(), received));
}

fn sent_only(managed: &mut ManagedIdentity) {
    managed.apply_sent_contact_request(sent_request());
}

/// A contact's payment to the first address of our receiving account for it.
fn payment() -> Transaction {
    payment_at(0)
}

fn payment_at(index: u32) -> Transaction {
    let address =
        derive_contact_payment_address(&receiving_xpub(), index, Network::Testnet).unwrap();
    transaction_paying(&[address], PAID, index)
}

/// What a host hands back for a wallet that knows the contact as `relation`
/// sets it: the wallet without key material, and `accounts` as the contact
/// accounts it stored. The queue of account builds is not part of it, as no
/// host returns it.
fn stored_wallet(
    relation: fn(&mut ManagedIdentity),
    accounts: &[AccountType],
    index: Option<u32>,
) -> ClientStartState {
    let mut wallet = Wallet::from_seed(
        Seed::new(seed()),
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .unwrap();
    for account_type in accounts {
        wallet
            .add_account(*account_type, Some(receiving_xpub()))
            .unwrap();
    }
    wallet.downgrade_to_external_signable();
    let wallet_id = wallet.compute_wallet_id();
    let mut wallet_info = ManagedWalletInfo::from_wallet(&wallet, 0);
    wallet_info.update_synced_height(SYNCED_HEIGHT);

    let mut managed = ManagedIdentity::new(
        fixtures::identity(owner(), BTreeMap::new()),
        index.unwrap_or(0),
    );
    managed.identity_index = index;
    relation(&mut managed);
    let mut identity_manager = IdentityManagerStartState::default();
    match index {
        Some(index) => {
            identity_manager
                .wallet_identities
                .entry(wallet_id)
                .or_default()
                .insert(index, managed);
        }
        None => {
            identity_manager
                .out_of_wallet_identities
                .insert(owner(), managed);
        }
    }

    ClientStartState {
        wallets: BTreeMap::from([(
            wallet_id,
            ClientWalletStartState {
                wallet,
                wallet_info,
                identity_manager,
                unused_asset_locks: BTreeMap::new(),
                unconfirmed_outgoing_txs: Vec::new(),
                dashpay_backfill: Default::default(),
                funding_issuance_floors: Default::default(),
            },
        )]),
        ..Default::default()
    }
}

async fn load(
    relation: fn(&mut ManagedIdentity),
    accounts: Vec<AccountType>,
    index: Option<u32>,
) -> (
    PlatformWalletManager<RecordingPersister>,
    Arc<PlatformWallet>,
) {
    let persister =
        RecordingPersister::new().loading(move || stored_wallet(relation, &accounts, index));
    let manager = PlatformWalletManager::new(
        Arc::new(mock_testnet()),
        Arc::new(persister),
        Arc::new(NoopTestEventHandler) as Arc<dyn PlatformEventHandler>,
    );
    manager.load_from_persistor().await.unwrap();
    let wallet_id = *manager.wallets.load().keys().next().expect("a wallet");
    let wallet = manager.registered_wallet(&wallet_id).await;
    (manager, wallet)
}

/// The drain a host runs when it unlocks a wallet it loaded.
async fn unlock(wallet: &PlatformWallet) {
    let provider = SeedCryptoProvider::from_seed(seed(), Network::Testnet);
    wallet
        .test_dashpay()
        .drain_pending_contact_crypto_verified(&provider, None)
        .await
        .unwrap();
}

async fn deliver(
    manager: &PlatformWalletManager<RecordingPersister>,
    wallet: &PlatformWallet,
    payment: &Transaction,
    height: u32,
) {
    let block = Block::dummy(height, vec![payment.clone()]);
    process_block_once(&manager.wallet_manager, wallet.wallet_id(), &block, height).await;
    wallet
        .test_dashpay()
        .reconcile_incoming_payments()
        .await
        .unwrap();
}

async fn assert_recorded(
    manager: &PlatformWalletManager<RecordingPersister>,
    wallet: &PlatformWallet,
    payment: &Transaction,
) {
    let wm = manager.wallet_manager.read().await;
    let info = wm.info(&wallet.wallet_id());
    let entry = info
        .managed(&owner())
        .dashpay()
        .payments
        .get(&payment.txid().to_string())
        .expect("the contact's payment is in the payment history");
    assert_eq!(entry.direction, PaymentDirection::Received);
    assert_eq!(entry.counterparty_id, contact());
    assert_eq!(entry.amount_duffs, PAID);
    assert_eq!(info.core_wallet.balance.confirmed(), PAID);
}

#[tokio::test]
async fn should_record_a_contacts_payment_after_loading_the_contact_without_its_account() {
    let (manager, wallet) = load(established, Vec::new(), Some(0)).await;
    let payment = payment();

    unlock(&wallet).await;

    {
        let wm = manager.wallet_manager.read().await;
        assert!(
            wm.scan_script_pubkeys_for(&wallet.wallet_id())
                .contains(&payment.output[0].script_pubkey),
            "the Core sync must watch the contact's receiving addresses"
        );
    }
    deliver(&manager, &wallet, &payment, SYNCED_HEIGHT + 1).await;
    assert_recorded(&manager, &wallet, &payment).await;
}

#[tokio::test]
async fn should_record_a_contacts_payment_after_loading_the_contact_with_its_account() {
    let (manager, wallet) = load(
        established,
        vec![receiving_account(), external_account()],
        Some(0),
    )
    .await;
    let payment = payment();

    deliver(&manager, &wallet, &payment, SYNCED_HEIGHT + 1).await;
    assert_recorded(&manager, &wallet, &payment).await;
}

/// A sender that skipped addresses paid past the ten of DIP-15 (seen on testnet at index 11).
#[tokio::test]
async fn should_record_a_payment_past_the_dip_15_window() {
    for accounts in [Vec::new(), vec![receiving_account(), external_account()]] {
        let (manager, wallet) = load(established, accounts, Some(0)).await;
        let payment = payment_at(19);

        unlock(&wallet).await;

        deliver(&manager, &wallet, &payment, SYNCED_HEIGHT + 1).await;
        assert_recorded(&manager, &wallet, &payment).await;
    }
}

#[tokio::test]
async fn should_find_a_payment_past_the_dip_15_window_that_was_scanned_over_after_a_resync() {
    let (manager, wallet) = load(established, vec![receiving_account()], Some(0)).await;
    let wallet_id = wallet.wallet_id();
    let payment = payment_at(11);
    let missed_at = REQUEST_HEIGHT + 300;
    let behind = || async {
        let wm = manager.wallet_manager.read().await;
        wm.wallets_behind(missed_at).contains(&wallet_id)
    };
    assert!(!behind().await);

    manager.resync_wallet(&wallet_id).await.unwrap();

    assert!(behind().await);
    deliver(&manager, &wallet, &payment, missed_at).await;
    assert_recorded(&manager, &wallet, &payment).await;
}

#[tokio::test]
async fn should_keep_the_wide_window_ahead_of_the_last_paid_address() {
    let (manager, wallet) = load(established, vec![receiving_account()], Some(0)).await;
    let watches = |payment: Transaction| {
        let manager = &manager;
        let wallet_id = wallet.wallet_id();
        async move {
            manager
                .wallet_manager
                .read()
                .await
                .scan_script_pubkeys_for(&wallet_id)
                .contains(&payment.output[0].script_pubkey)
        }
    };
    assert!(!watches(payment_at(20)).await);

    deliver(&manager, &wallet, &payment(), SYNCED_HEIGHT + 1).await;

    assert!(watches(payment_at(20)).await);
    assert!(!watches(payment_at(21)).await);
}

#[tokio::test]
async fn should_find_a_payment_missed_before_the_load_once_the_sent_requests_are_read() {
    let (manager, wallet) = load(established, Vec::new(), Some(0)).await;
    let wallet_id = wallet.wallet_id();
    let payment = payment();
    let missed_at = REQUEST_HEIGHT + 300;

    unlock(&wallet).await;
    manager
        .wallet_manager
        .write()
        .await
        .info_mut(&wallet_id)
        .managed_mut(&owner())
        .mark_sent_sweep_completed();
    let rewound_to = wallet
        .test_dashpay()
        .reconcile_dashpay_rescan()
        .await
        .unwrap();

    assert_eq!(rewound_to, Some(REQUEST_HEIGHT));
    assert!(manager
        .wallet_manager
        .read()
        .await
        .wallets_behind(missed_at)
        .contains(&wallet_id));
    deliver(&manager, &wallet, &payment, missed_at).await;
    assert_recorded(&manager, &wallet, &payment).await;
}

async fn queued_kinds(
    manager: &PlatformWalletManager<RecordingPersister>,
    wallet: &PlatformWallet,
) -> Vec<PendingContactCryptoKind> {
    let wm = manager.wallet_manager.read().await;
    wm.info(&wallet.wallet_id())
        .managed(&owner())
        .dashpay()
        .pending_contact_crypto
        .iter()
        .map(|entry| entry.key().kind)
        .collect()
}

#[tokio::test]
async fn should_queue_both_accounts_of_a_loaded_contact_that_has_neither() {
    let (manager, wallet) = load(established, Vec::new(), Some(0)).await;

    assert_eq!(
        queued_kinds(&manager, &wallet).await,
        [
            PendingContactCryptoKind::RegisterReceiving,
            PendingContactCryptoKind::RegisterExternal,
        ]
    );
}

#[tokio::test]
async fn should_queue_the_sending_account_of_a_loaded_contact_that_lacks_only_it() {
    let (manager, wallet) = load(established, vec![receiving_account()], Some(0)).await;

    // The receiving build is queued with it and finds its account in place.
    assert!(queued_kinds(&manager, &wallet)
        .await
        .contains(&PendingContactCryptoKind::RegisterExternal));
}

#[tokio::test]
async fn should_queue_the_receiving_account_of_a_loaded_contact_that_has_not_replied() {
    let (manager, wallet) = load(sent_only, Vec::new(), Some(0)).await;

    assert_eq!(
        queued_kinds(&manager, &wallet).await,
        [PendingContactCryptoKind::RegisterReceiving]
    );
}

#[tokio::test]
async fn should_queue_nothing_for_a_loaded_contact_that_has_its_accounts() {
    let (manager, wallet) = load(
        established,
        vec![receiving_account(), external_account()],
        Some(0),
    )
    .await;

    assert!(queued_kinds(&manager, &wallet).await.is_empty());
}

#[tokio::test]
async fn should_queue_nothing_for_a_contact_of_an_identity_the_wallet_does_not_own() {
    let (manager, wallet) = load(established, Vec::new(), None).await;

    assert!(queued_kinds(&manager, &wallet).await.is_empty());
}
