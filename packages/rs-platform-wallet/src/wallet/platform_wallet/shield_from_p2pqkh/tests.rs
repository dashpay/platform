use std::assert_matches;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dpp::platform_value::BinaryData;
use dpp::state_transition::shield_transition::methods::ShieldTransitionMethodsV0;
use dpp::ProtocolError;
use key_wallet::bip32::ChildIndex;
use key_wallet::{Mnemonic, Network, PlatformP2PKHAddress};

use super::*;
use crate::error::PaymentDelivery;
use crate::test_support::{
    pinned_mock_sdk_on_network_at, NoopTestEventHandler, P2pqkhStoringTestPersister,
    UnreachableProver,
};
use crate::wallet::platform_addresses::{
    P2pqkhAddressBook, P2pqkhAddressBranch, P2pqkhSeedSigner, DEFAULT_P2PQKH_KEY_TYPE,
};
use crate::wallet::platform_wallet::plan_shield_inputs;
use crate::wallet::shielded::operations::shield_fee_reserve_credits;
use crate::wallet::shielded::viewing_key_bind_tests::coordinator_at;
use crate::PlatformWalletManager;

const DASH: Credits = 100_000_000_000;

const MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

/// The size of the shield from one `P2pkh` address that a block of protocol version 16
/// executed, and what the block charged for the shield from one `P2pkh` and two `P2pqkh`
/// addresses: drive-abci's `shield::tests::post_quantum_inputs` builds both with the
/// builder the wallet uses, over a real proof.
const EXECUTED_P2PKH_SHIELD_SIZE: u64 = 8_297;
const CHARGED_FOR_ONE_P2PKH_AND_TWO_P2PQKH: Credits = 246_885_230;

fn seed() -> Zeroizing<[u8; 64]> {
    Mnemonic::from_phrase(MNEMONIC).unwrap().to_seed("")
}

fn p2pkh(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pkh([byte; 20])
}

fn p2pqkh(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pqkh([byte; 32])
}

fn ml_dsa_65(candidates: &[(PlatformAddress, Credits)]) -> BTreeMap<PlatformAddress, KeyType> {
    candidates
        .iter()
        .filter(|(address, _)| address.is_p2pqkh())
        .map(|(address, _)| (*address, KeyType::ML_DSA_65))
        .collect()
}

fn limits(platform_version: &PlatformVersion) -> ShieldInputLimits<'_> {
    let state_transitions = &platform_version.dpp.state_transitions;
    ShieldInputLimits {
        fee_reserve: shield_fee_reserve_credits(platform_version).unwrap(),
        min_input_amount: state_transitions.address_funds.min_input_amount,
        max_address_inputs: usize::from(state_transitions.max_address_inputs),
        platform_version,
    }
}

fn plan(candidates: &[(PlatformAddress, Credits)]) -> ShieldedShieldInputPlan {
    plan_shield_inputs_paying_for_bytes(
        candidates.to_vec(),
        &ml_dsa_65(candidates),
        &limits(PlatformVersion::latest()),
    )
    .unwrap()
}

fn size_of(inputs: &[(PlatformAddress, Credits)]) -> u64 {
    shield_size_with_full_witnesses(&inputs.iter().copied().collect(), &ml_dsa_65(inputs)).unwrap()
}

/// What input 0 keeps at the latest version for the shield that spends `inputs`.
fn reserve_for(inputs: &[(PlatformAddress, Credits)]) -> Credits {
    limits(PlatformVersion::latest()).reserve_at(size_of(inputs))
}

/// A balance that serializes to as many bytes as a reserve or an archive fee does: a
/// transition's size, and so what input 0 keeps, depends on the bytes of its amounts.
const SMALL: Credits = u32::MAX as Credits;

/// What a `P2pqkh` input holding less than 2^32 credits adds to the archive fee of a shield at
/// the latest version.
fn archive_fee_of_a_p2pqkh_input() -> Credits {
    reserve_for(&[(p2pkh(1), DASH), (p2pqkh(1), SMALL)]) - reserve_for(&[(p2pkh(1), DASH)])
}

/// Signs a `P2pkh` witness of the size a real one has, and counts what it was asked for.
#[derive(Debug, Default)]
struct HostSigner {
    asked: AtomicUsize,
}

#[async_trait]
impl Signer<PlatformAddress> for HostSigner {
    async fn sign(&self, _: &PlatformAddress, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        Ok(vec![0; AddressWitness::P2PKH_SIGNATURE_SIZE].into())
    }

    async fn sign_create_witness(
        &self,
        address: &PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Ok(AddressWitness::P2pkh {
            signature: self.sign(address, data).await?,
        })
    }

    fn can_sign_with(&self, address: &PlatformAddress) -> bool {
        matches!(address, PlatformAddress::P2pkh(_))
    }
}

/// The shield `signer` makes of `inputs`, with a bundle of the lengths a proved one has.
async fn signed_shield<S: Signer<PlatformAddress>>(
    inputs: &BTreeMap<PlatformAddress, Credits>,
    signer: &S,
) -> StateTransition {
    let action = SerializedAction {
        nullifier: [1; 32],
        rk: [2; 32],
        cmx: [3; 32],
        encrypted_note: vec![4; ENCRYPTED_NOTE_SIZE],
        cv_net: [5; 32],
        spend_auth_sig: [6; 64],
    };
    ShieldTransition::try_from_bundle_with_signer(
        inputs
            .iter()
            .map(|(address, credits)| (*address, (1, *credits)))
            .collect(),
        vec![action; SHIELD_NUM_ACTIONS],
        DASH,
        [7; 32],
        vec![8; Proof::expected_proof_size(SHIELD_NUM_ACTIONS)],
        [9; 64],
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
        signer,
        0,
        PlatformVersion::latest(),
    )
    .await
    .unwrap()
}

fn witnesses_of(transition: &StateTransition) -> &[AddressWitness] {
    let StateTransition::Shield(ShieldTransition::V0(shield)) = transition else {
        panic!("expected a shield");
    };
    &shield.input_witnesses
}

#[tokio::test]
async fn should_work_out_a_size_no_smaller_than_the_shield_its_signers_make() {
    let branch = P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE);
    let mut book = P2pqkhAddressBook::default();
    for (slot, hash) in book
        .derive_missing(&seed(), Network::Testnet, &[branch])
        .unwrap()
        .into_iter()
        .take(2)
    {
        book.insert_derived(slot, hash).unwrap();
    }
    let p2pqkh_signer = P2pqkhSeedSigner::new(&seed(), Network::Testnet, &book);
    let host = HostSigner::default();
    let signer = WithP2pqkhSigner {
        p2pqkh: &p2pqkh_signer,
        other: &host,
    };
    let key_types: BTreeMap<PlatformAddress, KeyType> = book
        .records()
        .map(|record| (record.address(), record.slot.branch.key_type))
        .collect();
    let inputs: BTreeMap<PlatformAddress, Credits> = key_types
        .keys()
        .copied()
        .chain([p2pkh(1)])
        .map(|address| (address, DASH))
        .collect();

    let estimated = shield_size_with_full_witnesses(&inputs, &key_types).unwrap();
    let shield = signed_shield(&inputs, &signer).await;
    let signed = shield.serialize_to_bytes().unwrap().len() as u64;

    // The seed signed for its two addresses and the host for its one.
    assert_eq!(host.asked.load(Ordering::SeqCst), 1);
    assert_eq!(
        witnesses_of(&shield)
            .iter()
            .map(|witness| matches!(witness, AddressWitness::P2pqkh { .. }))
            .collect::<Vec<_>>(),
        [false, true, true]
    );
    // The estimate takes every nonce and the amount at their largest.
    assert!(estimated >= signed, "{estimated} < {signed}");
    assert!(
        estimated <= signed + 4 * 3 + 8,
        "{estimated} > {signed} + 20"
    );

    let one_p2pkh = size_of(&[(p2pkh(1), DASH)]);
    assert!(
        (EXECUTED_P2PKH_SHIELD_SIZE..=EXECUTED_P2PKH_SHIELD_SIZE + 12).contains(&one_p2pkh),
        "{one_p2pkh}"
    );
}

#[test]
fn should_shield_from_post_quantum_addresses_alone() {
    let candidates = [
        (p2pqkh(1), 5 * DASH),
        (p2pqkh(2), DASH),
        (p2pqkh(3), 3 * DASH),
    ];
    let plan = plan(&candidates);
    let reserve = reserve_for(&candidates);

    // The lowest address pays the fee; the others follow by balance.
    assert_eq!(
        plan.usable_candidates,
        [candidates[0], candidates[2], candidates[1]]
    );
    assert_eq!(
        plan.preflight,
        ShieldedShieldPreflight {
            can_shield: true,
            account_balance_credits: 9 * DASH,
            usable_balance_credits: 9 * DASH,
            fee_reserve_credits: reserve,
            max_shieldable_credits: 9 * DASH - reserve,
            reason: None,
        }
    );
    assert_eq!(
        plan.select_inputs(9 * DASH - reserve).unwrap(),
        BTreeMap::from([
            (p2pqkh(1), 5 * DASH - reserve),
            (p2pqkh(2), DASH),
            (p2pqkh(3), 3 * DASH),
        ])
    );
    // Three witnesses of some 5.3 kB each are most of the bytes the reserve pays for.
    let metered = shield_fee_reserve_credits(PlatformVersion::latest()).unwrap();
    assert!(reserve - metered > 3 * 5_000 * 6_750, "{reserve}");
}

#[test]
fn should_take_the_fee_from_the_classical_address_that_sorts_first() {
    let candidates = [(p2pqkh(1), 5 * DASH), (p2pkh(9), DASH)];
    let plan = plan(&candidates);
    let reserve = reserve_for(&candidates);

    assert_eq!(plan.usable_candidates, [candidates[1], candidates[0]]);
    assert_eq!(plan.preflight.max_shieldable_credits, 6 * DASH - reserve);
    // What the classical address covers alone spends no post-quantum address.
    assert_eq!(
        plan.select_inputs(DASH - reserve).unwrap(),
        BTreeMap::from([(p2pkh(9), DASH - reserve)])
    );
    assert_eq!(
        plan.select_inputs(DASH).unwrap(),
        BTreeMap::from([(p2pkh(9), DASH - reserve), (p2pqkh(1), reserve)])
    );
}

#[test]
fn should_keep_more_than_a_block_charged_for_the_same_inputs() {
    let candidates = [(p2pkh(1), DASH), (p2pqkh(1), DASH), (p2pqkh(2), DASH)];
    let plan = plan(&candidates);
    assert_eq!(plan.usable_candidates.len(), 3);
    assert!(
        plan.preflight.fee_reserve_credits > CHARGED_FOR_ONE_P2PKH_AND_TWO_P2PQKH,
        "{}",
        plan.preflight.fee_reserve_credits
    );
    // The reserve of a version that does not count the bytes would not have paid for it.
    assert!(
        shield_fee_reserve_credits(PlatformVersion::latest()).unwrap()
            < CHARGED_FOR_ONE_P2PKH_AND_TWO_P2PQKH
    );
}

#[test]
fn should_leave_out_an_address_that_cannot_pay_for_its_own_bytes() {
    let its_bytes = archive_fee_of_a_p2pqkh_input();
    let min_input_amount = limits(PlatformVersion::latest()).min_input_amount;
    assert!(its_bytes > min_input_amount);

    let dust = [(p2pkh(1), DASH), (p2pqkh(1), its_bytes)];
    let plan = plan(&dust);
    assert_eq!(plan.usable_candidates, [dust[0]]);
    assert_eq!(plan.preflight.account_balance_credits, DASH + its_bytes);
    assert_eq!(
        plan.preflight.max_shieldable_credits,
        DASH - reserve_for(&dust[..1])
    );

    // A classical address with the same credits adds a hundred bytes, and is worth them.
    let classical = [(p2pkh(1), DASH), (p2pkh(2), its_bytes)];
    assert_eq!(self::plan(&classical).usable_candidates, classical);

    // One credit more than its bytes cost and the post-quantum address is spent.
    let worth_it = [(p2pkh(1), DASH), (p2pqkh(1), its_bytes + 1)];
    assert_eq!(self::plan(&worth_it).usable_candidates, worth_it);
}

#[test]
fn should_leave_out_an_address_the_fee_payer_cannot_keep_the_reserve_for() {
    // Input 0 holds the reserve of the shield from one post-quantum address, not from two.
    let payer = reserve_for(&[(p2pkh(1), SMALL), (p2pqkh(1), DASH)]) + 1;
    let candidates = [
        (p2pkh(1), payer),
        (p2pqkh(1), DASH),
        (p2pqkh(2), DASH / 1_000),
    ];
    assert!(candidates[2].1 > archive_fee_of_a_p2pqkh_input());
    assert!(payer <= reserve_for(&candidates));

    let plan = plan(&candidates);
    assert_eq!(plan.usable_candidates, candidates[..2]);
    assert_eq!(plan.preflight.fee_reserve_credits, payer - 1);
    assert_eq!(plan.preflight.max_shieldable_credits, DASH + 1);
}

#[test]
fn should_choose_the_largest_balances_a_transition_holds() {
    let platform_version = PlatformVersion::latest();
    let limits = limits(platform_version);
    let balance_of = |index: u8| u64::from(index) * DASH;
    let rising: Vec<(PlatformAddress, Credits)> = (1..=16u8)
        .map(|index| (p2pqkh(index), balance_of(index)))
        .collect();

    // Sixteen post-quantum inputs are within the count a transition takes and beyond its size.
    assert_eq!(limits.max_address_inputs, 16);
    let fitting = (1..=16usize)
        .take_while(|count| limits.holds(size_of(&rising[..*count])))
        .count();
    assert!((2..16).contains(&fitting), "{fitting}");

    // The largest balances are at the highest addresses: the lowest of them pays the fee.
    let plan = plan(&rising);
    let mut expected: Vec<(PlatformAddress, Credits)> = rising[16 - fitting..].to_vec();
    expected[1..].reverse();
    assert_eq!(plan.usable_candidates, expected);
    assert!(limits.holds(size_of(&plan.usable_candidates)));
    assert_eq!(
        plan.preflight.max_shieldable_credits,
        expected.iter().map(|(_, balance)| balance).sum::<u64>() - reserve_for(&expected)
    );

    // The largest balances are at the lowest addresses.
    let falling: Vec<(PlatformAddress, Credits)> = (1..=16u8)
        .map(|index| (p2pqkh(index), balance_of(17 - index)))
        .collect();
    assert_eq!(
        self::plan(&falling).usable_candidates,
        falling[..fitting].to_vec()
    );

    // Classical inputs are bounded by their count, and the largest are taken.
    let classical: Vec<(PlatformAddress, Credits)> = (1..=20u8)
        .map(|index| (p2pkh(index), balance_of(index)))
        .collect();
    let plan = self::plan(&classical);
    assert_eq!(plan.usable_candidates.len(), 16);
    assert_eq!(
        plan.preflight.usable_balance_credits,
        (5..=20u8).map(balance_of).sum::<u64>()
    );
}

#[test]
fn should_never_shield_less_for_counting_post_quantum_addresses() {
    // Sixteen classical addresses fill a transition. A post-quantum one holding a little
    // more than each would add a million credits and cost its bytes, far more.
    let classical: Vec<(PlatformAddress, Credits)> =
        (1..=16u8).map(|index| (p2pkh(index), DASH / 100)).collect();
    let classical_only = plan(&classical);
    let mut both = classical.clone();
    both.push((p2pqkh(1), DASH / 100 + 1_000_000));
    assert!(1_000_000 < archive_fee_of_a_p2pqkh_input());

    let counted = plan(&both);
    assert_eq!(counted.usable_candidates, classical_only.usable_candidates);
    assert_eq!(
        counted.preflight.max_shieldable_credits,
        classical_only.preflight.max_shieldable_credits
    );

    // A fee payer that holds the reserve for classical inputs alone keeps shielding them
    // when a large post-quantum balance it cannot keep the reserve for is counted.
    let payer = reserve_for(&[(p2pkh(1), SMALL), (p2pkh(2), DASH), (p2pkh(3), DASH)]) + 1;
    let classical = [(p2pkh(1), payer), (p2pkh(2), DASH), (p2pkh(3), DASH)];
    let mut both = classical.to_vec();
    both.push((p2pqkh(1), DASH / 2));
    assert!(
        plan(&both).preflight.max_shieldable_credits
            >= plan(&classical).preflight.max_shieldable_credits
    );
}

#[test]
fn should_shield_with_some_of_the_post_quantum_addresses_when_that_is_the_most() {
    // Too little for any of them to pay the fee itself.
    const CLASSICAL: Credits = 200_000_000;
    const POST_QUANTUM: Credits = 300_000_000;
    // The fee payer can keep the reserve for two post-quantum inputs and nothing more, or
    // for one of them and fourteen classical ones, which hold more together.
    let rest: Vec<(PlatformAddress, Credits)> = (2..=16u8)
        .map(|index| (p2pkh(index), CLASSICAL))
        .chain([(p2pqkh(1), POST_QUANTUM), (p2pqkh(2), POST_QUANTUM)])
        .collect();
    let with_both = [
        (p2pkh(1), SMALL),
        (p2pqkh(1), POST_QUANTUM),
        (p2pqkh(2), POST_QUANTUM),
    ];
    let mut candidates = vec![(p2pkh(1), reserve_for(&with_both) + 1)];
    candidates.extend(rest);

    let mut mixed = vec![candidates[0], (p2pqkh(1), POST_QUANTUM)];
    mixed.extend(candidates[1..15].iter().copied());
    assert_eq!(mixed.len(), 16);
    let most = mixed.iter().map(|(_, balance)| balance).sum::<u64>() - reserve_for(&mixed);
    let classical_only: Vec<_> = candidates[..16].to_vec();
    let both = [
        candidates[0],
        (p2pqkh(1), POST_QUANTUM),
        (p2pqkh(2), POST_QUANTUM),
    ];
    for worse in [&classical_only[..], &both[..]] {
        assert!(most > worse.iter().map(|(_, balance)| balance).sum::<u64>() - reserve_for(worse));
    }

    assert_eq!(plan(&candidates).preflight.max_shieldable_credits, most);
}

#[test]
fn should_not_shield_when_no_address_can_keep_the_reserve() {
    let reserve = reserve_for(&[(p2pqkh(1), SMALL)]);
    let candidates = [(p2pqkh(1), reserve), (p2pqkh(2), reserve / 2)];
    let plan = plan(&candidates);

    assert_eq!(
        plan.preflight,
        ShieldedShieldPreflight {
            can_shield: false,
            account_balance_credits: reserve + reserve / 2,
            usable_balance_credits: 0,
            fee_reserve_credits: reserve,
            max_shieldable_credits: 0,
            reason: Some(format!(
                "Platform payment account has {} credits, but no address can retain the \
                 {reserve}-credit shield fee reserve",
                reserve + reserve / 2
            )),
        }
    );
    assert_matches!(
        plan.select_inputs(1),
        Err(PlatformWalletError::PlatformShieldCapacityExceeded { .. })
    );

    // One credit above the reserve shields one credit.
    let plan = self::plan(&[(p2pqkh(1), reserve + 1)]);
    assert_eq!(plan.preflight.max_shieldable_credits, 1);
    assert_eq!(
        plan.select_inputs(1).unwrap(),
        BTreeMap::from([(p2pqkh(1), 1)])
    );

    let empty = self::plan(&[]);
    assert!(!empty.preflight.can_shield);
    assert_eq!(empty.preflight.fee_reserve_credits, reserve_for(&[]));
}

/// What consensus asks of the inputs `plan` selects for `amount`, with the fee row first.
fn assert_executes(
    plan: &ShieldedShieldInputPlan,
    candidates: &[(PlatformAddress, Credits)],
    amount: Credits,
) {
    let limits = limits(PlatformVersion::latest());
    let balances: BTreeMap<PlatformAddress, Credits> = candidates.iter().copied().collect();
    let selected = plan.select_inputs(amount).unwrap();
    let inputs: Vec<(PlatformAddress, Credits)> = selected
        .keys()
        .map(|address| (*address, balances[address]))
        .collect();

    assert!(selected.len() <= limits.max_address_inputs);
    assert!(limits.holds(size_of(&inputs)), "{amount}");
    // The claims are what each address may give at most, and the amount is taken from them
    // with the fee row last, so the fee row is left what it did not claim.
    assert!(selected.values().sum::<u64>() >= amount);
    for (index, (address, claim)) in selected.iter().enumerate() {
        assert!(*claim <= balances[address], "{address:?}");
        if index > 0 {
            assert!(*claim >= limits.min_input_amount, "{address:?}");
        }
    }
    let (fee_row, fee_row_claim) = selected.iter().next().unwrap();
    let kept = balances[fee_row] - fee_row_claim;
    assert!(kept >= plan.preflight.fee_reserve_credits, "{amount}");
    assert!(kept >= limits.reserve_at(size_of(&inputs)), "{amount}");
    // The shield adds the minimum fee to the fee row's claim, which the row must hold.
    assert!(kept >= limits.fee_reserve / 2, "{amount}");
}

#[test]
fn should_execute_every_amount_up_to_the_maximum_the_preflight_reports() {
    let its_bytes = archive_fee_of_a_p2pqkh_input();
    let rising: Vec<(PlatformAddress, Credits)> = (1..=16u8)
        .map(|index| (p2pqkh(index), u64::from(index) * DASH))
        .collect();
    let mixes: Vec<Vec<(PlatformAddress, Credits)>> = vec![
        vec![(p2pqkh(1), DASH)],
        vec![(p2pkh(1), DASH)],
        vec![(p2pkh(1), DASH), (p2pqkh(1), 3 * DASH), (p2pqkh(2), DASH)],
        vec![
            (p2pkh(1), its_bytes),
            (p2pkh(2), DASH),
            (p2pqkh(1), its_bytes),
        ],
        vec![(p2pqkh(1), DASH / 100), (p2pqkh(2), 7 * DASH)],
        rising,
    ];
    for candidates in mixes {
        let plan = plan(&candidates);
        let max = plan.preflight.max_shieldable_credits;
        assert!(plan.preflight.can_shield && max > 0, "{candidates:?}");
        for amount in [1, max / 3, max / 2, max - 1, max] {
            assert_executes(&plan, &candidates, amount);
        }
        assert_matches!(
            plan.select_inputs(max + 1),
            Err(PlatformWalletError::PlatformShieldCapacityExceeded { .. })
        );
    }
}

#[test]
fn should_keep_the_reserve_alone_where_no_archive_fee_is_charged() {
    let before = PlatformVersion::get(15).unwrap();
    assert!(before.dpp.methods.archive_fee.is_none());
    let limits = limits(before);
    let candidates = vec![(p2pkh(1), DASH), (p2pkh(2), 2 * DASH)];

    let counting_bytes =
        plan_shield_inputs_paying_for_bytes(candidates.clone(), &BTreeMap::new(), &limits).unwrap();
    assert_eq!(
        counting_bytes.preflight.fee_reserve_credits,
        limits.fee_reserve
    );
    let in_address_order = plan_shield_inputs(
        candidates,
        limits.fee_reserve,
        limits.min_input_amount,
        limits.max_address_inputs,
    )
    .unwrap();
    assert_eq!(counting_bytes.preflight, in_address_order.preflight);
}

type Manager = PlatformWalletManager<P2pqkhStoringTestPersister>;

/// A wallet registered from [`MNEMONIC`] on a backend that stores `P2pqkh` addresses.
async fn registered_wallet(sdk: dash_sdk::Sdk) -> (Arc<Manager>, Arc<PlatformWallet>) {
    let manager = Arc::new(PlatformWalletManager::new(
        Arc::new(sdk),
        Arc::new(P2pqkhStoringTestPersister),
        Arc::new(NoopTestEventHandler),
    ));
    let wallet = manager.seeded_wallet(Network::Testnet, &seed()).await;
    (manager, wallet)
}

/// Records `balance` as what Platform proved for the wallet's `P2pqkh` address `index`.
async fn fund_p2pqkh(wallet: &PlatformWallet, index: usize, balance: Credits) -> PlatformAddress {
    let address = wallet.platform().p2pqkh_addresses()[index].address();
    let mut proved = AddressInfos::new();
    proved.insert(
        address,
        Some(AddressInfo {
            address,
            nonce: 0,
            balance,
        }),
    );
    wallet
        .platform()
        .reconcile_address_infos(&proved, 100, "test")
        .await;
    address
}

/// Gives the `P2pkh` address `hash` of the wallet's first payment account `balance` credits,
/// as a wallet loaded from its store holds them.
async fn fund_p2pkh(wallet: &PlatformWallet, hash: [u8; 20], balance: Credits) -> PlatformAddress {
    let mut wallet_manager = wallet.wallet_manager().write().await;
    wallet_manager
        .get_wallet_info_mut(&wallet.wallet_id())
        .unwrap()
        .core_wallet
        .platform_payment_managed_account_at_index_mut(ChildIndex::new(0).unwrap())
        .unwrap()
        .set_address_credit_balance(PlatformP2PKHAddress::new(hash), balance, None);
    PlatformAddress::P2pkh(hash)
}

#[tokio::test]
async fn should_count_the_funded_p2pqkh_addresses_of_the_account() {
    let latest = PlatformVersion::latest().protocol_version;
    let (_manager, wallet) = registered_wallet(pinned_mock_sdk_on_network_at(latest)).await;
    let classical = fund_p2pkh(&wallet, [1; 20], DASH).await;

    // No `P2pqkh` address with credits: the wallet's seed is not asked for.
    assert!(!wallet.platform().shield_needs_p2pqkh_seed(0).await.unwrap());
    let classical_only = wallet.shielded_shield_preflight(0).await.unwrap();
    assert_eq!(
        wallet
            .shielded_shield_preflight_with_held_p2pqkh(0)
            .await
            .unwrap(),
        classical_only
    );
    assert_eq!(
        classical_only.max_shieldable_credits,
        DASH - reserve_for(&[(classical, DASH)])
    );

    let post_quantum = fund_p2pqkh(&wallet, 2, 3 * DASH).await;
    assert!(wallet.platform().shield_needs_p2pqkh_seed(0).await.unwrap());
    assert!(!wallet.platform().shield_needs_p2pqkh_seed(1).await.unwrap());
    let both = wallet
        .shielded_shield_preflight_with_held_p2pqkh(0)
        .await
        .unwrap();
    let reserve = reserve_for(&[(classical, DASH), (post_quantum, 3 * DASH)]);
    assert_eq!(
        both,
        ShieldedShieldPreflight {
            can_shield: true,
            account_balance_credits: 4 * DASH,
            usable_balance_credits: 4 * DASH,
            fee_reserve_credits: reserve,
            max_shieldable_credits: 4 * DASH - reserve,
            reason: None,
        }
    );
    // The call a host without the seed makes still plans from the `P2pkh` addresses alone.
    assert_eq!(
        wallet.shielded_shield_preflight(0).await.unwrap(),
        classical_only
    );

    // An address the shield's signer was not made with is not chosen.
    let unsigned = wallet
        .shielded_shield_plan_for_account(
            0,
            ShieldInputKinds::WithHeldP2pqkh,
            Some(&|address| *address != post_quantum),
        )
        .await
        .unwrap();
    assert_eq!(unsigned.preflight, classical_only);

    // The plan the shield executes signs with both signers.
    let plan = wallet
        .shielded_shield_plan_for_account(0, ShieldInputKinds::WithHeldP2pqkh, None)
        .await
        .unwrap();
    let inputs = plan.select_inputs(both.max_shieldable_credits).unwrap();
    assert_eq!(
        inputs,
        BTreeMap::from([(classical, DASH - reserve), (post_quantum, 3 * DASH)])
    );
    let p2pqkh_signer = wallet.platform().p2pqkh_signer(&seed()).await.unwrap();
    let host = HostSigner::default();
    let shield = signed_shield(
        &inputs,
        &WithP2pqkhSigner {
            p2pqkh: &p2pqkh_signer,
            other: &host,
        },
    )
    .await;
    assert_eq!(host.asked.load(Ordering::SeqCst), 1);
    assert_matches!(
        witnesses_of(&shield),
        [AddressWitness::P2pkh { .. }, AddressWitness::P2pqkh { .. }]
    );
}

#[tokio::test]
async fn should_plan_as_before_on_a_network_below_protocol_version_16() {
    let version_15 = PlatformVersion::get(15).unwrap();
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(version_15)
        .build()
        .unwrap();
    sdk.mock_verified_protocol_version(15).unwrap();
    let (_manager, wallet) = registered_wallet(sdk).await;
    fund_p2pkh(&wallet, [1; 20], DASH).await;
    fund_p2pkh(&wallet, [2; 20], 2 * DASH).await;
    // Credits the wallet holds for an address the network does not have yet.
    fund_p2pqkh(&wallet, 0, 5 * DASH).await;

    let reserve = shield_fee_reserve_credits(version_15).unwrap();
    let before = ShieldedShieldPreflight {
        can_shield: true,
        account_balance_credits: 3 * DASH,
        usable_balance_credits: 3 * DASH,
        fee_reserve_credits: reserve,
        max_shieldable_credits: 3 * DASH - reserve,
        reason: None,
    };
    assert_eq!(wallet.shielded_shield_preflight(0).await.unwrap(), before);
    assert_eq!(
        wallet
            .shielded_shield_preflight_with_held_p2pqkh(0)
            .await
            .unwrap(),
        before
    );
    assert!(!wallet.platform().shield_needs_p2pqkh_seed(0).await.unwrap());

    let plan = wallet
        .shielded_shield_plan_for_account(0, ShieldInputKinds::WithHeldP2pqkh, None)
        .await
        .unwrap();
    assert_eq!(
        plan.select_inputs(before.max_shieldable_credits).unwrap(),
        BTreeMap::from([(p2pkh(1), DASH - reserve), (p2pkh(2), 2 * DASH)])
    );
}

#[tokio::test]
async fn should_refuse_the_seed_of_another_wallet_before_anything_is_planned() {
    let (_manager, wallet) = registered_wallet(dash_sdk::Sdk::new_mock()).await;
    fund_p2pqkh(&wallet, 0, 5 * DASH).await;
    let directory = std::env::temp_dir().join(format!(
        "shield_from_p2pqkh_{}_{}",
        std::process::id(),
        hex::encode(&wallet.wallet_id()[..4])
    ));
    let coordinator = coordinator_at(&directory);
    let host = HostSigner::default();

    let foreign = wallet
        .shielded_shield_from_account_with_p2pqkh_seed(
            &coordinator,
            0,
            0,
            DASH,
            Some(Zeroizing::new([7; 64])),
            &host,
            UnreachableProver,
        )
        .await
        .unwrap_err();
    assert_eq!(foreign.payment_delivery(), PaymentDelivery::NotSent);
    assert!(
        format!("{foreign:?}").contains("SeedMismatch"),
        "{foreign:?}"
    );

    // With no seed, and with the wallet's own, the shield goes on to its admission, where a
    // wallet without shielded keys is refused as on the call that takes no seed.
    for own_seed in [None, Some(seed())] {
        assert_matches!(
            wallet
                .shielded_shield_from_account_with_p2pqkh_seed(
                    &coordinator,
                    0,
                    0,
                    DASH,
                    own_seed,
                    &host,
                    UnreachableProver,
                )
                .await,
            Err(PlatformWalletError::ShieldedNotBound)
        );
    }
    assert_matches!(
        wallet
            .shielded_shield_from_account_to_recipient_with_p2pqkh_seed(
                &coordinator,
                0,
                0,
                &[0xFF; 43],
                DASH,
                [0; 36],
                Some(seed()),
                &host,
                UnreachableProver,
            )
            .await,
        Err(PlatformWalletError::ShieldedBuildError(_))
    );
    assert_eq!(host.asked.load(Ordering::SeqCst), 0);
    let _ = std::fs::remove_dir_all(directory);
}
