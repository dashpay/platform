use super::spv_rescan_tests::NoopEventHandler;
use super::*;
use crate::test_support::NoopTestPersister;
use key_wallet::account::StandardAccountType;
use key_wallet::bip32::ChildIndex;
use key_wallet_manager::WalletManager;
use tokio::sync::RwLock;

use crate::events::PlatformEventHandler;
use crate::wallet::platform_wallet::PlatformWalletInfo;

/// Buckets of every account row the accessor returns, folded into one
/// `(confirmed, unconfirmed, immature, locked)` tuple. Only the funded
/// account carries UTXOs, so the fold IS that account's figure — and
/// it stays meaningful once the account is drained to nothing.
fn folded_buckets(rows: &[AccountBalanceRow]) -> (u64, u64, u64, u64) {
    rows.iter().fold((0, 0, 0, 0), |(c, u, i, l), row| {
        (
            c + row.balance.confirmed(),
            u + row.balance.unconfirmed(),
            i + row.balance.immature(),
            l + row.balance.locked(),
        )
    })
}

/// A manager whose wallet-manager IS the funded fixture's, so the
/// production accessor reads the very account the test mutates.
/// `account_balances_blocking` takes the manager, not a bare
/// `WalletManager`, and there is no constructor that adopts one — so
/// the fixture's value is moved into the freshly built manager's slot.
async fn manager_over_funded_fixture(
    funded: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
) -> Arc<PlatformWalletManager<NoopTestPersister>> {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::new(NoopTestPersister),
        event_handler,
    ));
    let adopted = std::mem::replace(
        &mut *funded.write().await,
        WalletManager::<PlatformWalletInfo>::new(key_wallet::Network::Testnet),
    );
    *manager.wallet_manager.write().await = adopted;
    manager
}

/// `account_balances_blocking` uses `blocking_read`, so it may only be
/// called off the async runtime's worker.
async fn account_buckets(
    manager: &Arc<PlatformWalletManager<NoopTestPersister>>,
    wallet_id: WalletId,
) -> (u64, u64, u64, u64) {
    let manager = Arc::clone(manager);
    tokio::task::spawn_blocking(move || {
        folded_buckets(&manager.account_balances_blocking(&wallet_id))
    })
    .await
    .expect("blocking accessor task")
}

/// The per-account figure the explorer/FFI reads must come from the
/// LIVE UTXO set, not the cached `balance` field: a self-authored
/// asset-lock spend can leave the cache stale long after selection —
/// which reads the UTXO set — has moved on.
///
/// Driven through `account_balances_blocking`, the accessor production
/// actually calls, and in three steps because "reports the live truth"
/// is more than "reports zero": it must first REPRODUCE a freshly
/// updated non-empty balance bucket for bucket (an implementation
/// returning `WalletCoreBalance::default()` passes an empty-set-only
/// test), then track a live re-classification the cache has not seen,
/// then track removal.
#[tokio::test]
async fn account_balances_blocking_ignores_the_stale_cache() {
    let (funded, wallet_id, _balance, _signer) =
        crate::test_support::funded_wallet_manager_with_outputs(
            StandardAccountType::BIP44Account,
            &[7_000_000, 3_000_000],
        )
        .await;
    let manager = manager_over_funded_fixture(funded).await;

    // 1. Agreement on a funded account. The accessor's fold and the
    //    cache are two implementations of the same bucket rules; if
    //    they disagree here, every later assertion is meaningless.
    let cached = {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet");
        let height = info.core_wallet.metadata.last_processed_height;
        let account = info
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("bip44 account 0");
        account.update_balance(height);
        account.balance
    };
    assert_eq!(cached.total(), 10_000_000, "fixture must be funded");
    assert_eq!(
        account_buckets(&manager, wallet_id).await,
        (
            cached.confirmed(),
            cached.unconfirmed(),
            cached.immature(),
            cached.locked()
        ),
        "the accessor must reproduce a freshly updated non-empty balance, bucket for bucket"
    );

    // 2. Re-classify one UTXO WITHOUT refreshing the cache. The
    //    accessor must move its value confirmed → locked live; a
    //    read of the cached `balance` field cannot.
    let locked_value = {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet");
        let account = info
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("bip44 account 0");
        let first = *account.utxos.keys().next().expect("funded utxo");
        let utxo = account.utxos.get_mut(&first).expect("funded utxo");
        utxo.is_locked = true;
        assert_eq!(
            account.balance, cached,
            "precondition: the cache must still hold the pre-lock figure"
        );
        utxo.txout.value
    };
    assert_eq!(
        account_buckets(&manager, wallet_id).await,
        (
            cached.confirmed() - locked_value,
            cached.unconfirmed(),
            cached.immature(),
            locked_value
        ),
        "the accessor must see the live lock: value out of confirmed, into locked"
    );

    // 3. Remove every UTXO — the shape an unprocessed self-spend
    //    (the asset-lock drain) leaves behind.
    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet");
        let account = info
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("bip44 account 0");
        account.utxos.clear();
        assert_eq!(
            account.balance.total(),
            cached.total(),
            "precondition: the cache must still hold the stale figure"
        );
    }
    assert_eq!(
        account_buckets(&manager, wallet_id).await,
        (0, 0, 0, 0),
        "the accessor must see the live (empty) UTXO set"
    );
}

/// A wallet that paid a contact holds a watch-only `DashpayExternalAccount`
/// whose UTXO set carries that payment: the address derives from the
/// contact's xpub, so the coin is the contact's. Hosts sum the rows into
/// the wallet's Core balance, so that row must report zero, while a
/// `DashpayReceivingFunds` account (this wallet's own xpub) still counts.
#[tokio::test]
async fn should_leave_a_contacts_watch_only_account_out_of_the_account_balances() {
    use dashcore::{BlockHash, Transaction};
    use key_wallet::bip32::{ExtendedPrivKey, ExtendedPubKey};
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    use key_wallet::managed_account::ManagedCoreFundsAccount;
    use key_wallet::transaction_checking::{
        BlockInfo, TransactionContext, WalletTransactionChecker,
    };
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

    const BIP44: u64 = 9_000_000;
    const RECEIVED_FROM_CONTACT: u64 = 2_000_000;
    const PAID_TO_CONTACT: u64 = 100_000;

    let (funded, wallet_id, _generation, _signer, receiving_type) =
        crate::test_support::funded_wallet_manager_with_contact(&[BIP44], &[RECEIVED_FROM_CONTACT])
            .await;

    // The contact's watch-only chain, built as
    // `register_external_contact_account` builds it, then paid into.
    let external_type = AccountType::DashpayExternalAccount {
        index: ChildIndex::ZERO,
        user_identity_id: [0xAA; 32],
        friend_identity_id: [0xBB; 32],
    };
    // The wallet's own Core balance (what `platform_wallet_get_balance`
    // reports), read after the payment lands.
    let wallet_balance = {
        let mut wm = funded.write().await;
        let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).expect("wallet");
        let contact_xpub = ExtendedPubKey::from_priv(
            &ExtendedPrivKey::new_master(key_wallet::Network::Testnet, &[7u8; 64])
                .expect("contact master key"),
        );
        let mut managed = ManagedCoreFundsAccount::from_account(&key_wallet::Account {
            parent_wallet_id: Some(wallet_id),
            account_type: external_type,
            network: key_wallet::Network::Testnet,
            account_xpub: contact_xpub,
            is_watch_only: true,
        })
        .expect("managed contact account");
        let contact_address = managed
            .next_address_with_info(Some(&contact_xpub))
            .expect("contact address")
            .address;
        wallet
            .add_account(external_type, Some(contact_xpub))
            .expect("add external account");
        info.core_wallet
            .accounts
            .insert_funds_bearing_account(managed)
            .expect("insert external account");

        let payment = Transaction::dummy(&contact_address, 2..3, &[PAID_TO_CONTACT]);
        let context = TransactionContext::InChainLockedBlock(BlockInfo::new(
            2,
            BlockHash::all_zeros(),
            1_700_000_100,
        ));
        assert!(
            info.check_core_transaction(&payment, context, wallet, true, true)
                .await
                .is_relevant,
            "the contact's chain must be monitored"
        );
        let held: u64 = info
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .values()
            .flat_map(|account| account.utxos.values())
            .map(|utxo| utxo.txout.value)
            .sum();
        assert_eq!(
            held, PAID_TO_CONTACT,
            "precondition: the external account's UTXO set holds the payment"
        );
        info.core_wallet.update_balance();
        info.core_wallet.balance().total()
    };

    let manager = manager_over_funded_fixture(funded).await;
    let rows = {
        let manager = Arc::clone(&manager);
        tokio::task::spawn_blocking(move || manager.account_balances_blocking(&wallet_id))
            .await
            .expect("blocking accessor task")
    };

    let external = rows
        .iter()
        .find(|row| row.account_type == external_type)
        .expect("the external account keeps its row");
    assert_eq!(
        external.balance.total(),
        0,
        "a contact's coins are not this wallet's balance"
    );
    assert!(
        external.keys_total > 0,
        "the row still reports the account's keys"
    );

    let receiving = rows
        .iter()
        .find(|row| row.account_type == receiving_type)
        .expect("the receiving account has a row");
    assert_eq!(
        receiving.balance.total(),
        RECEIVED_FROM_CONTACT,
        "coins a contact sent to this wallet are this wallet's"
    );

    let total: u64 = rows.iter().map(|row| row.balance.total()).sum();
    assert_eq!(
        total,
        BIP44 + RECEIVED_FROM_CONTACT,
        "the rows sum to the wallet's own coins"
    );
    assert_eq!(
        total, wallet_balance,
        "the rows sum to the wallet balance, which already leaves contacts' coins out"
    );
}

/// Bucket-policy companion to
/// [`account_balances_blocking_ignores_the_stale_cache`], asserted
/// directly on the fold: `computed_core_balance` duplicates
/// `ManagedCoreFundsAccount::update_balance`'s classification rules,
/// and nothing in the type system keeps the two in step.
#[tokio::test]
async fn computed_core_balance_matches_update_balance_bucket_for_bucket() {
    let (wallet_manager, wallet_id, _balance, _signer) =
        crate::test_support::funded_wallet_manager_with_outputs(
            StandardAccountType::BIP44Account,
            &[7_000_000, 3_000_000],
        )
        .await;

    let mut wm = wallet_manager.write().await;
    let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet");
    let height = info.core_wallet.metadata.last_processed_height;
    let account = info
        .core_wallet
        .accounts
        .standard_bip44_accounts
        .get_mut(&ChildIndex::ZERO)
        .expect("bip44 account 0");

    account.update_balance(height);
    let funded = account.balance;
    assert_eq!(funded.total(), 10_000_000, "fixture must be funded");
    assert_eq!(
        computed_core_balance(account, height),
        funded,
        "the fold must reproduce a freshly updated non-empty balance, bucket for bucket"
    );

    let first = *account.utxos.keys().next().expect("funded utxo");
    let locked_value = {
        let utxo = account.utxos.get_mut(&first).expect("funded utxo");
        utxo.is_locked = true;
        utxo.txout.value
    };
    let live = computed_core_balance(account, height);
    assert_eq!(
        live.locked(),
        locked_value,
        "the locked UTXO must be bucketed as locked"
    );
    assert_eq!(
        live.confirmed(),
        funded.confirmed() - locked_value,
        "and must have left the confirmed bucket"
    );
    assert_eq!(
        live.total(),
        funded.total(),
        "locking moves value between buckets, it does not destroy it"
    );

    account.utxos.clear();
    assert_eq!(
        computed_core_balance(account, height).total(),
        0,
        "the fold must see the live (empty) UTXO set"
    );
}
