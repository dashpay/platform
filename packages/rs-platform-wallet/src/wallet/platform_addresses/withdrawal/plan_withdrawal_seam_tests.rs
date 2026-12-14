use std::collections::BTreeSet;
use std::sync::Arc;

use dash_sdk::Sdk;
use dpp::address_funds::{AddressWitness, PlatformAddress};
use dpp::identity::signer::Signer;
use dpp::platform_value::BinaryData;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use key_wallet::bip32::{ChildIndex, ChildNumber, DerivationPath};
use key_wallet::managed_account::address_pool::{
    AddressInfo as PoolAddressInfo, AddressPool, AddressPoolType,
};
use key_wallet::managed_account::managed_platform_account::ManagedPlatformAccount;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::{Network, PlatformP2PKHAddress};
use key_wallet_manager::WalletManager;
use tokio::sync::RwLock;

use super::{AddressFundsFeeStrategy, CoreScript, InputSelection, PlatformWalletError};
use crate::error::PaymentDelivery;
use crate::test_support::{platform_address_wallet_in, TEST_PLATFORM_WALLET_MNEMONIC};
use crate::wallet::platform_wallet::PlatformWalletInfo;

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
        ChildNumber::Hardened(ChildIndex::new_const(9)),
        ChildNumber::Hardened(ChildIndex::new_const(1)),
        ChildNumber::Hardened(ChildIndex::new_const(17)),
        ChildNumber::Hardened(ChildIndex::ZERO),
        ChildNumber::Hardened(ChildIndex::ZERO),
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
            ChildNumber::Hardened(ChildIndex::new_const(9)),
            ChildNumber::Hardened(ChildIndex::new_const(1)),
            ChildNumber::Hardened(ChildIndex::new_const(17)),
            ChildNumber::Hardened(ChildIndex::ZERO),
            ChildNumber::Hardened(ChildIndex::ZERO),
        ]);
        let mut pool = AddressPool::new_without_generation(
            base_path,
            AddressPoolType::Absent,
            20,
            Network::Testnet,
        );
        pool.insert(pool_entry(recipient_byte, 0))
            .expect("store recipient row");
        pool.insert(pool_entry(origin_byte, 1))
            .expect("store origin row");

        let mut platform_account = ManagedPlatformAccount::new(
            ChildIndex::new_const(ACCOUNT),
            ChildIndex::ZERO,
            pool,
            false,
        );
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
            .platform_payment_managed_account_at_index(ChildIndex::new_const(ACCOUNT))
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
        .plan_withdrawal_from_p2pkh(ACCOUNT, None, 1, Some(pv))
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
            ChildNumber::Hardened(ChildIndex::new_const(9)),
            ChildNumber::Hardened(ChildIndex::new_const(1)),
            ChildNumber::Hardened(ChildIndex::new_const(17)),
            ChildNumber::Hardened(ChildIndex::ZERO),
            ChildNumber::Hardened(ChildIndex::ZERO),
        ]);
        // Empty pool: no `pool.addresses.insert(..)` — the derived pool
        // has not been repopulated by a sync yet.
        let pool = AddressPool::new_without_generation(
            base_path,
            AddressPoolType::Absent,
            20,
            Network::Testnet,
        );
        let mut platform_account = ManagedPlatformAccount::new(
            ChildIndex::new_const(ACCOUNT),
            ChildIndex::ZERO,
            pool,
            false,
        );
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
            .platform_payment_managed_account_at_index(ChildIndex::new_const(ACCOUNT))
            .expect("platform account");
        assert!(
            account.addresses.addresses().is_empty(),
            "test setup: the derived pool must be empty (post-relaunch state)"
        );
    }

    let wallet_manager = Arc::new(RwLock::new(wm));
    let wallet = platform_address_wallet_in(sdk, wallet_manager, wallet_id);

    let pv = PlatformVersion::latest();
    let plan = wallet
        .plan_withdrawal_from_p2pkh(ACCOUNT, None, 1, Some(pv))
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

#[derive(Debug)]
struct UnusedAddressSigner;

#[async_trait::async_trait]
impl Signer<PlatformAddress> for UnusedAddressSigner {
    async fn sign(
        &self,
        _key: &PlatformAddress,
        _data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        unreachable!("a withdrawal whose planning read failed must not sign")
    }

    async fn sign_create_witness(
        &self,
        _key: &PlatformAddress,
        _data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        unreachable!("a withdrawal whose planning read failed must not sign")
    }

    fn can_sign_with(&self, _key: &PlatformAddress) -> bool {
        false
    }
}

/// The balance read a withdrawal of a wallet-chosen input set plans from
/// fails before anything is signed or broadcast, so the withdrawal ends
/// `NotSent`; an unwrapped SDK error would read as possibly sent.
#[tokio::test]
async fn should_classify_a_failed_withdrawal_planning_read_as_not_sent() {
    const ACCOUNT: u32 = 0;
    let funded_byte = 0x44u8;

    // No `fetch_many` expectation: the planner's balance read fails.
    let sdk = Arc::new(Sdk::new_mock());

    let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
    let wallet_id = wm
        .create_wallet_from_mnemonic(
            TEST_PLATFORM_WALLET_MNEMONIC,
            0,
            WalletAccountCreationOptions::None,
        )
        .expect("create wallet");
    {
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
        let base_path = DerivationPath::from(vec![
            ChildNumber::Hardened(ChildIndex::new_const(9)),
            ChildNumber::Hardened(ChildIndex::new_const(1)),
            ChildNumber::Hardened(ChildIndex::new_const(17)),
            ChildNumber::Hardened(ChildIndex::ZERO),
            ChildNumber::Hardened(ChildIndex::ZERO),
        ]);
        let mut pool = AddressPool::new_without_generation(
            base_path,
            AddressPoolType::Absent,
            20,
            Network::Testnet,
        );
        pool.insert(pool_entry(funded_byte, 0))
            .expect("store funded row");
        let mut platform_account = ManagedPlatformAccount::new(
            ChildIndex::new_const(ACCOUNT),
            ChildIndex::ZERO,
            pool,
            false,
        );
        platform_account.set_address_credit_balance(
            PlatformP2PKHAddress::new([funded_byte; 20]),
            dpp::dash_to_credits!(0.05),
            None,
        );
        info.core_wallet
            .accounts
            .insert_platform_account(platform_account);
    }
    let wallet = platform_address_wallet_in(sdk, Arc::new(RwLock::new(wm)), wallet_id);

    let error = wallet
        .withdraw(
            ACCOUNT,
            InputSelection::AutoForAmount(dpp::dash_to_credits!(0.01)),
            CoreScript::new_p2pkh([0x55; 20]),
            1,
            AddressFundsFeeStrategy::default(),
            Some(PlatformVersion::latest()),
            &UnusedAddressSigner,
        )
        .await
        .expect_err("the planning read has no answer");

    match &error {
        PlatformWalletError::RefusedBeforeDispatch { source } => assert!(
            matches!(**source, PlatformWalletError::Sdk(_)),
            "the refusal keeps the SDK's read error, got {source:?}"
        ),
        other => panic!("expected a refusal before dispatch, got {other:?}"),
    }
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}

/// Records the bytes it is asked to sign, then refuses to sign.
#[derive(Debug, Default)]
struct RefusingAddressSigner {
    asked: std::sync::Mutex<Vec<Vec<u8>>>,
}

impl RefusingAddressSigner {
    fn refuse(&self, data: &[u8]) -> dpp::ProtocolError {
        self.asked.lock().expect("signer log").push(data.to_vec());
        dpp::ProtocolError::Generic("test signer refuses".to_string())
    }

    fn asked(&self) -> Vec<Vec<u8>> {
        self.asked.lock().expect("signer log").clone()
    }
}

#[async_trait::async_trait]
impl dpp::identity::signer::Signer<PlatformAddress> for RefusingAddressSigner {
    async fn sign(
        &self,
        _key: &PlatformAddress,
        data: &[u8],
    ) -> Result<dpp::platform_value::BinaryData, dpp::ProtocolError> {
        Err(self.refuse(data))
    }

    async fn sign_create_witness(
        &self,
        _key: &PlatformAddress,
        data: &[u8],
    ) -> Result<dpp::address_funds::AddressWitness, dpp::ProtocolError> {
        Err(self.refuse(data))
    }

    fn can_sign_with(&self, _key: &PlatformAddress) -> bool {
        true
    }
}

/// After planning, a withdrawal of a wallet-chosen input set goes
/// straight to signing, one past the nonce the planning read returned.
/// Only that read is answered here: any other read fails, as a timeout
/// would, and such a failure could only be classed as possibly sent.
#[tokio::test]
async fn withdraw_signs_with_the_planning_read_and_reads_nothing_else() {
    use dash_sdk::query_types::{AddressInfo, AddressInfos};

    use dpp::state_transition::address_credit_withdrawal_transition::methods::AddressCreditWithdrawalTransitionMethodsV0;
    use dpp::state_transition::address_credit_withdrawal_transition::AddressCreditWithdrawalTransition;
    use dpp::withdrawal::Pooling;

    use super::{AddressFundsFeeStrategy, CoreScript, InputSelection};

    const ACCOUNT: u32 = 0;
    let funded_byte = 0x66u8;
    let dust_byte = 0x77u8;
    let funded_balance: u64 = dpp::dash_to_credits!(0.05);

    // The planning read covers both candidates; a read of the selected
    // input alone has no answer.
    let mut sdk = dash_sdk::Sdk::new_mock();
    let query: BTreeSet<PlatformAddress> = [platform_addr(funded_byte), platform_addr(dust_byte)]
        .into_iter()
        .collect();
    let response: AddressInfos = [
        (
            platform_addr(funded_byte),
            Some(AddressInfo {
                address: platform_addr(funded_byte),
                nonce: 7,
                balance: funded_balance,
            }),
        ),
        (
            platform_addr(dust_byte),
            Some(AddressInfo {
                address: platform_addr(dust_byte),
                nonce: 1,
                balance: 1,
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

    let mut wm =
        WalletManager::<crate::wallet::platform_wallet::PlatformWalletInfo>::new(Network::Testnet);
    let wallet_id = wm
        .create_wallet_with_random_mnemonic(WalletAccountCreationOptions::None)
        .expect("create wallet");
    {
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
        let base_path = DerivationPath::from(vec![
            ChildNumber::Hardened(ChildIndex::new_const(9)),
            ChildNumber::Hardened(ChildIndex::new_const(1)),
            ChildNumber::Hardened(ChildIndex::new_const(17)),
            ChildNumber::Hardened(ChildIndex::ZERO),
            ChildNumber::Hardened(ChildIndex::ZERO),
        ]);
        let mut pool = AddressPool::new_without_generation(
            base_path,
            AddressPoolType::Absent,
            20,
            Network::Testnet,
        );
        pool.insert(pool_entry(funded_byte, 0))
            .expect("store funded row");
        pool.insert(pool_entry(dust_byte, 1))
            .expect("store dust row");
        let mut platform_account = ManagedPlatformAccount::new(
            ChildIndex::new_const(ACCOUNT),
            ChildIndex::ZERO,
            pool,
            false,
        );
        platform_account.set_address_credit_balance(
            PlatformP2PKHAddress::new([funded_byte; 20]),
            funded_balance,
            None,
        );
        platform_account.set_address_credit_balance(
            PlatformP2PKHAddress::new([dust_byte; 20]),
            1,
            None,
        );
        info.core_wallet
            .accounts
            .insert_platform_account(platform_account);
    }
    let wallet = platform_address_wallet_in(sdk, Arc::new(RwLock::new(wm)), wallet_id);

    let amount = dpp::dash_to_credits!(0.01);
    let output_script = CoreScript::new_p2pkh([0x55; 20]);
    let pv = PlatformVersion::latest();
    let signer = RefusingAddressSigner::default();
    let error = wallet
        .withdraw(
            ACCOUNT,
            InputSelection::AutoForAmount(amount),
            output_script.clone(),
            1,
            AddressFundsFeeStrategy::default(),
            Some(pv),
            &signer,
        )
        .await
        .expect_err("the signer refuses");
    assert!(
        !signer.asked().is_empty(),
        "the withdrawal must reach signing without another read, got {error:?}"
    );

    // What the signer is asked to sign for the planned inputs at `nonce`.
    let plan = wallet
        .plan_withdrawal(ACCOUNT, Some(amount), 1, &signer, Some(pv))
        .await
        .expect("plan from the answered read");
    let signable_at = |nonce: u32| {
        let inputs = plan
            .inputs
            .iter()
            .map(|(address, credits)| (*address, (nonce, *credits)))
            .collect();
        let fee_strategy = plan.fee_strategy.clone();
        let output_script = output_script.clone();
        async move {
            let expected = RefusingAddressSigner::default();
            let _ = AddressCreditWithdrawalTransition::try_from_inputs_with_signer(
                inputs,
                None,
                fee_strategy,
                1,
                Pooling::Never,
                output_script,
                &expected,
                0,
                pv,
            )
            .await;
            expected.asked()
        }
    };
    assert_ne!(signable_at(7).await, signable_at(8).await);
    assert_eq!(
        signer.asked(),
        signable_at(8).await,
        "signed one past the planning read's nonce 7"
    );
}

#[test]
fn inputs_are_signed_one_past_the_planning_nonce() {
    use std::collections::BTreeMap;

    use super::inputs_with_next_nonce;

    let inputs = BTreeMap::from([(platform_addr(0x01), 5), (platform_addr(0x02), 9)]);
    let nonces = BTreeMap::from([(platform_addr(0x01), 3), (platform_addr(0x02), 0)]);
    assert_eq!(
        inputs_with_next_nonce(inputs, &nonces).expect("nonces left"),
        BTreeMap::from([(platform_addr(0x01), (4, 5)), (platform_addr(0x02), (1, 9))])
    );

    let exhausted = BTreeMap::from([(platform_addr(0x01), u32::MAX)]);
    let error = inputs_with_next_nonce(BTreeMap::from([(platform_addr(0x01), 5)]), &exhausted)
        .expect_err("no nonce left");
    assert_eq!(
        error.payment_delivery(),
        crate::error::PaymentDelivery::NotSent
    );
}

/// A wallet whose platform account holds one known address, and a mock SDK
/// whose `fetch_many` reports `balance` for it: what the planner reads.
async fn wallet_with_one_funded_address(
    byte: u8,
    balance: u64,
) -> crate::wallet::PlatformAddressWallet {
    use dash_sdk::query_types::{AddressInfo, AddressInfos};

    let mut sdk = dash_sdk::Sdk::new_mock();
    let query: BTreeSet<PlatformAddress> = [platform_addr(byte)].into_iter().collect();
    let response: AddressInfos = [(
        platform_addr(byte),
        Some(AddressInfo {
            address: platform_addr(byte),
            nonce: 1,
            balance,
        }),
    )]
    .into_iter()
    .collect();
    sdk.mock()
        .expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(query, Some(response))
        .await
        .expect("set fetch_many expectation");

    let mut wm =
        WalletManager::<crate::wallet::platform_wallet::PlatformWalletInfo>::new(Network::Testnet);
    let wallet_id = wm
        .create_wallet_with_random_mnemonic(WalletAccountCreationOptions::None)
        .expect("create wallet");
    {
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
        let base_path = DerivationPath::from(vec![
            ChildNumber::Hardened(ChildIndex::new_const(9)),
            ChildNumber::Hardened(ChildIndex::new_const(1)),
            ChildNumber::Hardened(ChildIndex::new_const(17)),
            ChildNumber::Hardened(ChildIndex::ZERO),
            ChildNumber::Hardened(ChildIndex::ZERO),
        ]);
        let mut pool = AddressPool::new_without_generation(
            base_path,
            AddressPoolType::Absent,
            20,
            Network::Testnet,
        );
        pool.insert(pool_entry(byte, 0)).expect("store the address");
        let platform_account =
            ManagedPlatformAccount::new(ChildIndex::ZERO, ChildIndex::ZERO, pool, false);
        info.core_wallet
            .accounts
            .insert_platform_account(platform_account);
    }
    platform_address_wallet_in(Arc::new(sdk), Arc::new(RwLock::new(wm)), wallet_id)
}

/// The public amount preflight reads 0 as the default rate: 20,000,000
/// credits clears the minimum at 1 duff/byte but not at 144, and a rate of
/// 0 reports the same minimum as 144, through the planner `withdraw` runs.
#[tokio::test]
async fn should_preflight_a_rate_of_zero_at_the_default_rate() {
    use dash_sdk::platform::transition::DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE;
    use dpp::withdrawal::min_withdrawal_amount_with_core_fee;

    const AMOUNT: u64 = 20_000_000;
    let wallet = wallet_with_one_funded_address(0x33, 1_000_000_000).await;
    let default_minimum = min_withdrawal_amount_with_core_fee(
        DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE,
        wallet.sdk.version(),
    );
    assert!(
        AMOUNT < default_minimum,
        "test setup: below the default rate's minimum"
    );

    wallet
        .preflight_withdrawal_amount(0, AMOUNT, 1)
        .await
        .expect("20,000,000 credits clears the minimum at 1 duff/byte");

    for rate in [0, DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE] {
        let error = wallet
            .preflight_withdrawal_amount(0, AMOUNT, rate)
            .await
            .expect_err("20,000,000 credits is below the minimum at the default rate");
        assert!(
            matches!(
                error,
                crate::PlatformWalletError::WithdrawalAmountOutOfRange { min, .. }
                    if min == default_minimum
            ),
            "rate {rate}: {error:?}"
        );
    }
}

/// A signer that returns a placeholder P2PKH witness: enough for the SDK to
/// build a transition and run its structure check, which is all these
/// tests reach.
#[derive(Debug)]
struct PlaceholderSigner;

#[async_trait::async_trait]
impl dpp::identity::signer::Signer<PlatformAddress> for PlaceholderSigner {
    async fn sign(
        &self,
        _key: &PlatformAddress,
        _data: &[u8],
    ) -> Result<dpp::platform_value::BinaryData, dpp::ProtocolError> {
        Ok(dpp::platform_value::BinaryData::new(vec![1; 65]))
    }

    async fn sign_create_witness(
        &self,
        _key: &PlatformAddress,
        _data: &[u8],
    ) -> Result<dpp::address_funds::AddressWitness, dpp::ProtocolError> {
        Ok(dpp::address_funds::AddressWitness::P2pkh {
            signature: dpp::platform_value::BinaryData::new(vec![1; 65]),
        })
    }

    fn can_sign_with(&self, key: &PlatformAddress) -> bool {
        key.is_p2pkh()
    }
}

/// Withdraws 100,000,000 credits from one address with a known nonce at
/// `rate` and returns the failure: the mock SDK answers no broadcast, so a
/// transition that passes the SDK's structure check fails there instead.
async fn withdrawal_failure_at(rate: u32) -> String {
    use dpp::address_funds::AddressFundsFeeStrategyStep;
    use dpp::identity::core_script::CoreScript;

    let byte = 0x44;
    let wallet = wallet_with_one_funded_address(byte, 1_000_000_000).await;
    let inputs = [(platform_addr(byte), (1, 100_000_000))]
        .into_iter()
        .collect();
    let error = wallet
        .withdraw(
            0,
            super::InputSelection::ExplicitWithNonces(inputs),
            CoreScript::new_p2pkh([0x55; 20]),
            rate,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            None,
            &PlaceholderSigner,
        )
        .await
        .expect_err("the mock SDK answers no broadcast");
    format!("{error:?}")
}

/// `withdraw` itself reads 0 as the default rate before the SDK builds the
/// transition: at 0 it broadcasts the same transition as at 144, while an
/// unaccepted rate is refused by the structure check before it gets there.
#[tokio::test]
async fn should_submit_a_rate_of_zero_at_the_default_rate() {
    const CORE_FEE_ERROR: &str = "InvalidCreditWithdrawalTransitionCoreFeeError";
    // The mock SDK has no answer for a broadcast, so a transition that
    // passes every check before it fails here and nowhere else.
    const UNANSWERED_BROADCAST: &str = "BroadcastStateTransitionRequest";

    let unaccepted = withdrawal_failure_at(4).await;
    assert!(
        unaccepted.contains(CORE_FEE_ERROR),
        "4 duffs/byte is not a Fibonacci rate: {unaccepted}"
    );

    let at_default = withdrawal_failure_at(super::DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE).await;
    assert!(
        at_default.contains(UNANSWERED_BROADCAST),
        "the default rate must pass the structure check and reach the broadcast: {at_default}"
    );
    // The fixture is deterministic, so the same rate builds the same
    // transition: rate 0 must broadcast exactly what the default does,
    // and rate 1, which also reaches the broadcast, something else.
    assert_eq!(
        withdrawal_failure_at(0).await,
        at_default,
        "rate 0 must be submitted at the default rate"
    );
    assert_ne!(
        withdrawal_failure_at(1).await,
        at_default,
        "the broadcast request must tell rates apart"
    );
}
