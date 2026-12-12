use std::collections::BTreeSet;
use std::sync::Arc;

use dpp::address_funds::PlatformAddress;
use dpp::version::PlatformVersion;
use key_wallet::bip32::{ChildNumber, DerivationPath};
use key_wallet::managed_account::address_pool::{
    AddressInfo as PoolAddressInfo, AddressPool, AddressPoolType,
};
use key_wallet::managed_account::managed_platform_account::ManagedPlatformAccount;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::{Network, PlatformP2PKHAddress};
use key_wallet_manager::WalletManager;
use tokio::sync::RwLock;

use crate::test_support::platform_address_wallet_in;

/// A deterministic testnet P2PKH address for a known 20-byte hash.
fn address_for(byte: u8) -> dashcore::Address {
    PlatformP2PKHAddress::new([byte; 20]).to_address(Network::Testnet)
}

/// The `PlatformAddress::P2pkh` a given hash byte maps to (what
/// `plan_withdrawal` derives from a pool entry, and the mock query key).
fn platform_addr(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pkh([byte; 20])
}

/// Build a `PoolAddressInfo` for a known testnet P2PKH address at `index`,
/// via the public script-pubkey constructor (no private key needed).
fn pool_entry(byte: u8, index: u32) -> PoolAddressInfo {
    let address = address_for(byte);
    let base_path = DerivationPath::from(vec![
        ChildNumber::from_hardened_idx(9).expect("purpose"),
        ChildNumber::from_hardened_idx(1).expect("coin type"),
        ChildNumber::from_hardened_idx(17).expect("feature"),
        ChildNumber::from_hardened_idx(0).expect("subfeature"),
        ChildNumber::from_hardened_idx(0).expect("account"),
    ]);
    PoolAddressInfo::new_from_script_pubkey_p2pkh(
        address.script_pubkey(),
        index,
        base_path,
        Network::Testnet,
    )
    .expect("known testnet P2PKH script")
}

/// The DOUBLED cache case: the recipient address's cached
/// `address_credit_balance` is 200M (2× reality — the ADDR-04 bug), but the
/// chain (via mocked `fetch_many`) reports its true 100M. `plan_withdrawal`
/// must size that input at the on-chain 100M, so the plan is spendable and
/// the spend path's `ensure_address_balance` would accept it — the cache's
/// doubled value must NOT leak into the plan.
#[tokio::test]
async fn plan_withdrawal_sizes_inputs_from_chain_not_doubled_cache() {
    use dash_sdk::query_types::{AddressInfo, AddressInfos};

    const ACCOUNT: u32 = 0;

    // Addr#0 = the ADDR-02 recipient; Addr#1 = the large fee-source origin.
    let recipient_byte = 0x11u8;
    let origin_byte = 0x22u8;
    let recipient_on_chain: u64 = 100_000_000;
    let recipient_cached_doubled: u64 = 200_000_000; // the bug's 2x cache
    let origin_balance: u64 = dpp::dash_to_credits!(0.05);

    // --- Mock SDK: fetch_many returns the TRUE on-chain balances. The
    // query key is the exact BTreeSet plan_withdrawal builds from the pool.
    let mut sdk = dash_sdk::Sdk::new_mock();
    let query: BTreeSet<PlatformAddress> =
        [platform_addr(recipient_byte), platform_addr(origin_byte)]
            .into_iter()
            .collect();
    let response: AddressInfos = [
        (
            platform_addr(recipient_byte),
            Some(AddressInfo {
                address: platform_addr(recipient_byte),
                nonce: 1,
                balance: recipient_on_chain,
            }),
        ),
        (
            platform_addr(origin_byte),
            Some(AddressInfo {
                address: platform_addr(origin_byte),
                nonce: 1,
                balance: origin_balance,
            }),
        ),
    ]
    .into_iter()
    .collect();
    sdk.mock()
        .expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(query, Some(response))
        .await
        .expect("set fetch_many expectation");
    let sdk = Arc::new(sdk);

    // --- Wallet manager with a platform account whose pool holds the two
    // known addresses, and whose CACHE is seeded with the DOUBLED recipient
    // balance (the stale/wrong value the planner must ignore).
    let mut wm =
        WalletManager::<crate::wallet::platform_wallet::PlatformWalletInfo>::new(Network::Testnet);
    let wallet_id = wm
        .create_wallet_with_random_mnemonic(WalletAccountCreationOptions::None)
        .expect("create wallet");
    {
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
        let base_path = DerivationPath::from(vec![
            ChildNumber::from_hardened_idx(9).expect("purpose"),
            ChildNumber::from_hardened_idx(1).expect("coin type"),
            ChildNumber::from_hardened_idx(17).expect("feature"),
            ChildNumber::from_hardened_idx(0).expect("subfeature"),
            ChildNumber::from_hardened_idx(0).expect("account"),
        ]);
        let mut pool = AddressPool::new_without_generation(
            base_path,
            AddressPoolType::Absent,
            20,
            Network::Testnet,
        );
        pool.addresses.insert(0, pool_entry(recipient_byte, 0));
        pool.addresses.insert(1, pool_entry(origin_byte, 1));

        let mut platform_account = ManagedPlatformAccount::new(ACCOUNT, 0, pool, false);
        // Seed the cache to DISAGREE with the chain: recipient doubled.
        platform_account.set_address_credit_balance(
            PlatformP2PKHAddress::new([recipient_byte; 20]),
            recipient_cached_doubled,
            None,
        );
        platform_account.set_address_credit_balance(
            PlatformP2PKHAddress::new([origin_byte; 20]),
            origin_balance,
            None,
        );
        info.core_wallet
            .accounts
            .insert_platform_account(platform_account);
    }

    // Sanity: the cache really holds the doubled value the planner must
    // ignore.
    {
        let account = wm
            .get_wallet_info(&wallet_id)
            .expect("wallet info")
            .core_wallet
            .platform_payment_managed_account_at_index(ACCOUNT)
            .expect("platform account");
        assert_eq!(
            account.address_credit_balance(&PlatformP2PKHAddress::new([recipient_byte; 20])),
            recipient_cached_doubled,
            "test setup: the cache must hold the doubled recipient balance"
        );
    }

    let wallet_manager = Arc::new(RwLock::new(wm));
    let wallet = platform_address_wallet_in(sdk, wallet_manager, wallet_id);

    // --- Plan against a fixed version, then assert the recipient input is
    // sized from the CHAIN (100M), not the doubled cache (200M).
    let pv = PlatformVersion::latest();
    let plan = wallet
        .plan_withdrawal(ACCOUNT, 1, pv)
        .await
        .expect("plan must succeed against the on-chain balances");

    assert_eq!(
        plan.inputs.get(&platform_addr(recipient_byte)).copied(),
        Some(recipient_on_chain),
        "the recipient input must be sized from the on-chain balance (100M), \
         NOT the doubled cache (200M)"
    );
    assert_ne!(
        plan.inputs.get(&platform_addr(recipient_byte)).copied(),
        Some(recipient_cached_doubled),
        "the doubled cached balance must never leak into the plan (ADDR-04)"
    );

    // The origin is the fee source (largest), so it is planned at
    // balance − fee; it must still be ≤ its on-chain balance.
    let origin_planned = plan
        .inputs
        .get(&platform_addr(origin_byte))
        .copied()
        .expect("origin input present");
    assert!(
        origin_planned <= origin_balance,
        "the fee-source input must not exceed its on-chain balance"
    );
    assert_eq!(
        origin_planned,
        origin_balance - plan.estimated_fee,
        "the fee source keeps exactly the estimated-fee headroom"
    );
}

/// Post-relaunch hydration bug: right after a fresh app relaunch the
/// derived pool (`addresses.addresses`) is EMPTY until a platform sync
/// repopulates it, but `initialize_from_persisted` has already hydrated
/// the `address_balances` map from the persisted `platform_addresses`
/// rows via `set_address_credit_balance(.., None)` — which writes the
/// balance map but never the pool. A candidate enumeration that read only
/// the pool saw zero candidates and failed with "No funded addresses
/// available" even though the balance (and the on-chain funds) were
/// present. This pins the fix: the candidate SET is the UNION of the pool
/// and the balance-map keys, so a withdraw works immediately after launch.
/// (`auto_select_inputs` on the transfer path shares the identical union
/// enumeration.)
#[tokio::test]
async fn plan_withdrawal_finds_candidates_from_balance_map_when_pool_empty() {
    use dash_sdk::query_types::{AddressInfo, AddressInfos};

    const ACCOUNT: u32 = 0;
    let funded_byte = 0x33u8;
    let funded_balance: u64 = dpp::dash_to_credits!(0.05);

    // --- Mock SDK: the candidate SET must be built from the hydrated
    // balance map alone (the pool is empty), so the fetch_many query key
    // is exactly the single funded address.
    let mut sdk = dash_sdk::Sdk::new_mock();
    let query: BTreeSet<PlatformAddress> = [platform_addr(funded_byte)].into_iter().collect();
    let response: AddressInfos = [(
        platform_addr(funded_byte),
        Some(AddressInfo {
            address: platform_addr(funded_byte),
            nonce: 1,
            balance: funded_balance,
        }),
    )]
    .into_iter()
    .collect();
    sdk.mock()
        .expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(query, Some(response))
        .await
        .expect("set fetch_many expectation");
    let sdk = Arc::new(sdk);

    // --- Wallet manager with a platform account whose derived pool is
    // EMPTY (the post-relaunch state) but whose `address_balances` map is
    // hydrated exactly the way `initialize_from_persisted` leaves it.
    let mut wm =
        WalletManager::<crate::wallet::platform_wallet::PlatformWalletInfo>::new(Network::Testnet);
    let wallet_id = wm
        .create_wallet_with_random_mnemonic(WalletAccountCreationOptions::None)
        .expect("create wallet");
    {
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
        let base_path = DerivationPath::from(vec![
            ChildNumber::from_hardened_idx(9).expect("purpose"),
            ChildNumber::from_hardened_idx(1).expect("coin type"),
            ChildNumber::from_hardened_idx(17).expect("feature"),
            ChildNumber::from_hardened_idx(0).expect("subfeature"),
            ChildNumber::from_hardened_idx(0).expect("account"),
        ]);
        // Empty pool: no `pool.addresses.insert(..)` — the derived pool
        // has not been repopulated by a sync yet.
        let pool = AddressPool::new_without_generation(
            base_path,
            AddressPoolType::Absent,
            20,
            Network::Testnet,
        );
        let mut platform_account = ManagedPlatformAccount::new(ACCOUNT, 0, pool, false);
        // Hydrate ONLY the balance map (key_source None ⇒ pool untouched),
        // mirroring `initialize_from_persisted`.
        platform_account.set_address_credit_balance(
            PlatformP2PKHAddress::new([funded_byte; 20]),
            funded_balance,
            None,
        );
        info.core_wallet
            .accounts
            .insert_platform_account(platform_account);
    }

    // Sanity: the derived pool really is empty — the bug's precondition.
    {
        let account = wm
            .get_wallet_info(&wallet_id)
            .expect("wallet info")
            .core_wallet
            .platform_payment_managed_account_at_index(ACCOUNT)
            .expect("platform account");
        assert!(
            account.addresses.addresses.is_empty(),
            "test setup: the derived pool must be empty (post-relaunch state)"
        );
    }

    let wallet_manager = Arc::new(RwLock::new(wm));
    let wallet = platform_address_wallet_in(sdk, wallet_manager, wallet_id);

    let pv = PlatformVersion::latest();
    let plan = wallet
        .plan_withdrawal(ACCOUNT, 1, pv)
        .await
        .expect("plan must succeed from the hydrated balance map even with an empty pool");

    // The funded address — discoverable ONLY via the balance-map union —
    // is the sole input, and as the only (largest) input it is the fee
    // source, planned at balance − fee.
    let planned = plan
        .inputs
        .get(&platform_addr(funded_byte))
        .copied()
        .expect("the balance-map-only address must be selected as an input");
    assert_eq!(
        planned,
        funded_balance - plan.estimated_fee,
        "the sole input is the fee source, planned at balance − estimated fee"
    );
}
