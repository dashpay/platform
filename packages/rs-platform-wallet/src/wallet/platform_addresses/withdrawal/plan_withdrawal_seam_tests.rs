use crate::test_support::prelude::*;
use std::sync::Mutex;

use dash_sdk::dapi_grpc::platform::v0::GetAddressesInfosRequest;
use dash_sdk::platform::Query;
use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dash_sdk::Sdk;
use dpp::address_funds::AddressWitness;
use dpp::identity::signer::Signer;
use dpp::state_transition::address_credit_withdrawal_transition::methods::AddressCreditWithdrawalTransitionMethodsV0;
use dpp::state_transition::address_credit_withdrawal_transition::AddressCreditWithdrawalTransition;
use dpp::withdrawal::Pooling;
use dpp::ProtocolError;
use key_wallet::{
    bip32::{ChildNumber, DerivationPath},
    managed_account::{
        address_pool::{AddressInfo as PoolAddressInfo, AddressPool, AddressPoolType},
        managed_platform_account::ManagedPlatformAccount,
    },
    PlatformP2PKHAddress,
};
use tokio::sync::RwLock;

use super::{inputs_with_next_nonce, AddressFundsFeeStrategy, CoreScript, InputSelection};
use crate::error::PaymentDelivery;
use crate::test_support::{
    platform_address_wallet_in, platform_wallet_with_sdk, TEST_PLATFORM_WALLET_MNEMONIC,
};
use crate::PlatformWallet;

fn address_for(byte: u8) -> dashcore::Address {
    PlatformP2PKHAddress::new([byte; 20]).to_address(Network::Testnet)
}

fn platform_addr(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pkh([byte; 20])
}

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
    .unwrap()
}

#[tokio::test]
async fn plan_withdrawal_sizes_inputs_from_chain_not_doubled_cache() {
    use dash_sdk::query_types::{AddressInfo, AddressInfos};

    const ACCOUNT: u32 = 0;

    let recipient_byte = 0x11u8;
    let origin_byte = 0x22u8;
    let recipient_on_chain: u64 = 100_000_000;
    let recipient_cached_doubled: u64 = 200_000_000; // the bug's 2x cache
    let origin_balance: u64 = dpp::dash_to_credits!(0.05);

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
        .unwrap();
    let sdk = Arc::new(sdk);

    let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
    let wallet_id = wm
        .create_wallet_with_random_mnemonic(WalletAccountCreationOptions::None)
        .unwrap();
    {
        let info = wm.info_mut(&wallet_id);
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
        pool.insert(pool_entry(recipient_byte, 0)).unwrap();
        pool.insert(pool_entry(origin_byte, 1)).unwrap();

        let mut platform_account = ManagedPlatformAccount::new(
            ChildIndex::new_const(ACCOUNT),
            ChildIndex::ZERO,
            pool,
            false,
        );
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

    {
        let account = wm
            .info(&wallet_id)
            .core_wallet
            .platform_payment_managed_account_at_index(ChildIndex::new_const(ACCOUNT))
            .unwrap();
        assert_eq!(
            account.address_credit_balance(&PlatformP2PKHAddress::new([recipient_byte; 20])),
            recipient_cached_doubled
        );
    }

    let wallet_manager = Arc::new(RwLock::new(wm));
    let wallet = platform_address_wallet_in(sdk, wallet_manager, wallet_id);

    let pv = PlatformVersion::latest();
    let plan = wallet
        .plan_withdrawal_from_p2pkh(ACCOUNT, None, 1, Some(pv))
        .await
        .unwrap();

    assert_eq!(
        plan.inputs.get(&platform_addr(recipient_byte)).copied(),
        Some(recipient_on_chain)
    );
    assert_ne!(
        plan.inputs.get(&platform_addr(recipient_byte)).copied(),
        Some(recipient_cached_doubled)
    );

    let origin_planned = plan
        .inputs
        .get(&platform_addr(origin_byte))
        .copied()
        .unwrap();
    assert!(origin_planned <= origin_balance);
    assert_eq!(origin_planned, origin_balance - plan.estimated_fee);
}

#[tokio::test]
async fn plan_withdrawal_finds_candidates_from_balance_map_when_pool_empty() {
    use dash_sdk::query_types::{AddressInfo, AddressInfos};

    const ACCOUNT: u32 = 0;
    let funded_byte = 0x33u8;
    let funded_balance: u64 = dpp::dash_to_credits!(0.05);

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
        .unwrap();
    let sdk = Arc::new(sdk);

    let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
    let wallet_id = wm
        .create_wallet_with_random_mnemonic(WalletAccountCreationOptions::None)
        .unwrap();
    {
        let info = wm.info_mut(&wallet_id);
        let base_path = DerivationPath::from(vec![
            ChildNumber::Hardened(ChildIndex::new_const(9)),
            ChildNumber::Hardened(ChildIndex::new_const(1)),
            ChildNumber::Hardened(ChildIndex::new_const(17)),
            ChildNumber::Hardened(ChildIndex::ZERO),
            ChildNumber::Hardened(ChildIndex::ZERO),
        ]);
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
        platform_account.set_address_credit_balance(
            PlatformP2PKHAddress::new([funded_byte; 20]),
            funded_balance,
            None,
        );
        info.core_wallet
            .accounts
            .insert_platform_account(platform_account);
    }

    {
        let account = wm
            .info(&wallet_id)
            .core_wallet
            .platform_payment_managed_account_at_index(ChildIndex::new_const(ACCOUNT))
            .unwrap();
        assert!(account.addresses.addresses().is_empty());
    }

    let wallet_manager = Arc::new(RwLock::new(wm));
    let wallet = platform_address_wallet_in(sdk, wallet_manager, wallet_id);

    let pv = PlatformVersion::latest();
    let plan = wallet
        .plan_withdrawal_from_p2pkh(ACCOUNT, None, 1, Some(pv))
        .await
        .unwrap();

    let planned = plan
        .inputs
        .get(&platform_addr(funded_byte))
        .copied()
        .unwrap();
    assert_eq!(planned, funded_balance - plan.estimated_fee);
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
    let sdk = Sdk::new_mock();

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
    let wallet = platform_wallet_with_sdk(Arc::new(RwLock::new(wm)), wallet_id, sdk).await;

    let error = wallet
        .platform()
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
    asked: Mutex<Vec<Vec<u8>>>,
}

impl RefusingAddressSigner {
    fn refuse(&self, data: &[u8]) -> ProtocolError {
        self.asked.lock().expect("signer log").push(data.to_vec());
        ProtocolError::Generic("test signer refuses".to_string())
    }

    fn asked(&self) -> Vec<Vec<u8>> {
        self.asked.lock().expect("signer log").clone()
    }
}

#[async_trait::async_trait]
impl Signer<PlatformAddress> for RefusingAddressSigner {
    async fn sign(&self, _key: &PlatformAddress, data: &[u8]) -> Result<BinaryData, ProtocolError> {
        Err(self.refuse(data))
    }

    async fn sign_create_witness(
        &self,
        _key: &PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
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
async fn should_sign_with_the_planning_read_and_read_nothing_else() {
    const ACCOUNT: u32 = 0;
    let funded_byte = 0x66u8;
    let dust_byte = 0x77u8;
    let funded_balance: u64 = dpp::dash_to_credits!(0.05);

    // The planning read covers both candidates; a read of the selected
    // input alone has no answer.
    let mut sdk = Sdk::new_mock();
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
    let planning_read: GetAddressesInfosRequest =
        Query::<GetAddressesInfosRequest>::query(&query, &sdk.query_settings())
            .expect("planning read request");
    sdk.mock()
        .expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(query, Some(response))
        .await
        .expect("set fetch_many expectation");
    let wallet = wallet_with_cached_balances(
        sdk.clone(),
        ACCOUNT,
        &[(funded_byte, funded_balance), (dust_byte, 1)],
    )
    .await;
    let wallet = wallet.platform();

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
    assert_eq!(
        sdk.mock().request_count(&planning_read).await,
        1,
        "the planning read runs once and is not repeated before signing"
    );

    // What the signer is asked to sign for the planned inputs at `nonce`.
    let plan = wallet
        .plan_withdrawal(ACCOUNT, Some(amount), 1, &signer, Some(pv))
        .await
        .expect("plan from the answered read");
    let signable_at = |nonce: u32| {
        signable_for(
            &plan,
            move |_| nonce,
            output_script.clone(),
            PlatformVersion::latest(),
        )
    };
    assert_ne!(signable_at(7).await, signable_at(8).await);
    assert_eq!(
        signer.asked(),
        signable_at(8).await,
        "signed one past the planning read's nonce 7"
    );
}

/// A plan whose inputs were read in separate lookups signs each input one
/// past the nonce its own address returned.
#[tokio::test]
async fn should_sign_each_input_one_past_its_own_lookups_nonce() {
    const ACCOUNT: u32 = 0;
    let funded = [(0x61u8, 3u32), (0x62u8, 11u32)];
    let balance: u64 = dpp::dash_to_credits!(0.02);

    let mut one_per_lookup = PlatformVersion::latest().clone();
    one_per_lookup.drive_abci.query.max_returned_elements = 1;
    let pv: &'static PlatformVersion = Box::leak(Box::new(one_per_lookup));

    let mut sdk = Sdk::new_mock();
    for (byte, nonce) in funded {
        let address = platform_addr(byte);
        let response: AddressInfos = [(
            address,
            Some(AddressInfo {
                address,
                nonce,
                balance,
            }),
        )]
        .into_iter()
        .collect();
        sdk.mock()
            .expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(
                BTreeSet::from([address]),
                Some(response),
            )
            .await
            .expect("set fetch_many expectation");
    }
    let wallet =
        wallet_with_cached_balances(sdk, ACCOUNT, &funded.map(|(byte, _)| (byte, balance))).await;
    let wallet = wallet.platform();

    let output_script = CoreScript::new_p2pkh([0x55; 20]);
    let signer = RefusingAddressSigner::default();
    let error = wallet
        .withdraw(
            ACCOUNT,
            InputSelection::Auto,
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
        "the withdrawal must reach signing, got {error:?}"
    );

    let plan = wallet
        .plan_withdrawal(ACCOUNT, None, 1, &signer, Some(pv))
        .await
        .expect("plan from the answered reads");
    assert_eq!(
        plan.inputs.keys().copied().collect::<Vec<_>>(),
        funded.map(|(byte, _)| platform_addr(byte)).to_vec(),
        "both addresses, each from its own lookup, are inputs"
    );
    let nonce_of = |address: &PlatformAddress| {
        funded
            .iter()
            .find(|(byte, _)| platform_addr(*byte) == *address)
            .map(|(_, nonce)| *nonce)
            .expect("a funded address")
    };
    let latest = PlatformVersion::latest();
    let own_next = signable_for(&plan, |a| nonce_of(a) + 1, output_script.clone(), latest).await;
    // Every input signs the same bytes, which hold every input's nonce, so
    // the one request the refusing signer sees also covers the last input.
    let last_input = *plan.inputs.keys().last().expect("two inputs");
    let last_input_off = signable_for(
        &plan,
        |a| nonce_of(a) + if *a == last_input { 2 } else { 1 },
        output_script,
        latest,
    )
    .await;
    assert_ne!(own_next, last_input_off);
    assert_eq!(
        signer.asked(),
        own_next,
        "each input signed one past its own address's nonce"
    );
}

/// What a signer is asked to sign for `plan`'s inputs, each at `nonce_of`
/// its address.
async fn signable_for(
    plan: &super::WithdrawalPlan,
    nonce_of: impl Fn(&PlatformAddress) -> u32,
    output_script: CoreScript,
    platform_version: &PlatformVersion,
) -> Vec<Vec<u8>> {
    let inputs = plan
        .inputs
        .iter()
        .map(|(address, credits)| (*address, (nonce_of(address), *credits)))
        .collect();
    let expected = RefusingAddressSigner::default();
    let _ = AddressCreditWithdrawalTransition::try_from_inputs_with_signer(
        inputs,
        None,
        plan.fee_strategy.clone(),
        1,
        Pooling::Never,
        output_script,
        &expected,
        0,
        platform_version,
    )
    .await;
    expected.asked()
}

/// A wallet whose platform account `account` holds one pool row per byte,
/// with the given cached credit balance.
async fn wallet_with_cached_balances(sdk: Sdk, account: u32, rows: &[(u8, u64)]) -> PlatformWallet {
    let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
    let wallet_id = wm
        .create_wallet_from_mnemonic(
            TEST_PLATFORM_WALLET_MNEMONIC,
            0,
            WalletAccountCreationOptions::None,
        )
        .expect("create wallet");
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
    for (index, (byte, _)) in rows.iter().enumerate() {
        pool.insert(pool_entry(*byte, index as u32))
            .expect("store pool row");
    }
    let mut platform_account = ManagedPlatformAccount::new(
        ChildIndex::new_const(account),
        ChildIndex::ZERO,
        pool,
        false,
    );
    for (byte, balance) in rows {
        platform_account.set_address_credit_balance(
            PlatformP2PKHAddress::new([*byte; 20]),
            *balance,
            None,
        );
    }
    info.core_wallet
        .accounts
        .insert_platform_account(platform_account);
    platform_wallet_with_sdk(Arc::new(RwLock::new(wm)), wallet_id, sdk).await
}

#[test]
fn should_sign_inputs_one_past_the_planning_nonce() {
    let inputs = BTreeMap::from([(platform_addr(0x01), 5), (platform_addr(0x02), 9)]);
    let nonces = BTreeMap::from([(platform_addr(0x01), 3), (platform_addr(0x02), 0)]);
    assert_eq!(
        inputs_with_next_nonce(inputs, &nonces).expect("nonces left"),
        BTreeMap::from([(platform_addr(0x01), (4, 5)), (platform_addr(0x02), (1, 9))])
    );

    let exhausted = BTreeMap::from([(platform_addr(0x01), u32::MAX)]);
    let error = inputs_with_next_nonce(BTreeMap::from([(platform_addr(0x01), 5)]), &exhausted)
        .expect_err("no nonce left");
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}

/// A wallet whose platform account holds one known address, and a mock SDK
/// whose `fetch_many` reports `balance` for it: what the planner reads.
async fn wallet_with_one_funded_address(byte: u8, balance: u64) -> PlatformWallet {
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
    platform_wallet_with_sdk(Arc::new(RwLock::new(wm)), wallet_id, sdk).await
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
    let wallet = wallet.platform();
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
/// `rate` and returns the failure: the mock SDK answers neither the broadcast
/// nor the wait for its result, so a transition that passes the structure check
/// fails in that wait instead.
async fn withdrawal_failure_at(rate: u32) -> String {
    use dpp::address_funds::AddressFundsFeeStrategyStep;
    use dpp::identity::core_script::CoreScript;

    let byte = 0x44;
    let wallet = wallet_with_one_funded_address(byte, 1_000_000_000).await;
    let inputs = [(platform_addr(byte), (1, 100_000_000))]
        .into_iter()
        .collect();
    let error = wallet
        .platform()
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
        .expect_err("the mock SDK answers no wait");
    format!("{error:?}")
}

/// `withdraw` itself reads 0 as the default rate before it builds the
/// transition: at 0 it sends the same transition as at 144, while an
/// unaccepted rate is refused by the structure check before it gets there.
#[tokio::test]
async fn should_submit_a_rate_of_zero_at_the_default_rate() {
    const CORE_FEE_ERROR: &str = "InvalidCreditWithdrawalTransitionCoreFeeError";
    // The mock SDK has no answer for a result, so a transition that was sent
    // fails here and nowhere else. The request names the transition's hash.
    const UNANSWERED_WAIT: &str = "WaitForStateTransitionResultRequest";

    let unaccepted = withdrawal_failure_at(4).await;
    assert!(
        unaccepted.contains(CORE_FEE_ERROR),
        "4 duffs/byte is not a Fibonacci rate: {unaccepted}"
    );

    let at_default = withdrawal_failure_at(super::DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE).await;
    assert!(
        at_default.contains(UNANSWERED_WAIT),
        "the default rate must pass the structure check and be sent: {at_default}"
    );
    // The fixture is deterministic, so the same rate builds the same
    // transition: rate 0 must send exactly what the default does, and
    // rate 1, which is sent too, something else.
    assert_eq!(
        withdrawal_failure_at(0).await,
        at_default,
        "rate 0 must be submitted at the default rate"
    );
    assert_ne!(
        withdrawal_failure_at(1).await,
        at_default,
        "the request must tell rates apart"
    );
}
