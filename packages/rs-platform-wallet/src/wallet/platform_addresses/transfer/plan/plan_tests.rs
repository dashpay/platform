use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};

use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dpp::address_funds::{AddressFundsFeeStrategyStep, AddressWitness, PlatformAddress};
use dpp::consensus::codes::ErrorWithCode;
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::KeyType;
use dpp::platform_value::BinaryData;
use dpp::util::ml_dsa_65 as ml_dsa_65_sizes;
use dpp::version::PlatformVersion;

use super::*;
use crate::error::PaymentDelivery;
use crate::test_support::cold_mock_sdk_on_network_at;
use crate::wallet::platform_addresses::transfer::p2pqkh_auto_select_tests::{
    full_wallet_on, SignsP2pqkhOnly,
};
use crate::PlatformWallet;

const DASH: Credits = 100_000_000_000;

const DEDUCT: [AddressFundsFeeStrategyStep; 1] = [AddressFundsFeeStrategyStep::DeductFromInput(0)];
const REDUCE: [AddressFundsFeeStrategyStep; 1] = [AddressFundsFeeStrategyStep::ReduceOutput(0)];

fn p2pkh(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pkh([byte; 20])
}

fn p2pqkh(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pqkh([byte; 32])
}

fn ml_dsa_65(candidates: &AutoSelectCandidates) -> BTreeMap<PlatformAddress, KeyType> {
    candidates
        .iter()
        .filter(|(address, _)| address.is_p2pqkh())
        .map(|(address, _)| (*address, KeyType::ML_DSA_65))
        .collect()
}

/// The most output 0 can carry, with the selection itself asked.
fn most_sendable(
    candidates: &AutoSelectCandidates,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    key_types: &BTreeMap<PlatformAddress, KeyType>,
    version: &PlatformVersion,
) -> Credits {
    max_sendable(
        candidates,
        outputs,
        fee_strategy,
        key_types,
        version,
        |raised| {
            Ok(
                plan_auto_transfer(candidates.clone(), raised, fee_strategy, key_types, version)
                    .is_ok(),
            )
        },
    )
    .unwrap()
}

/// An amount the account cannot fund is answered with the most it can send, but not when the
/// planning of a smaller amount could not be finished: that is the error, and no amount.
#[test]
fn should_fail_where_an_amount_could_not_be_asked() {
    let latest = PlatformVersion::latest();
    let candidates = vec![(p2pqkh(1), 2 * DASH)];
    let key_types = ml_dsa_65(&candidates);
    let outputs = BTreeMap::from([(p2pqkh(0xEE), 3 * DASH)]);

    let most = max_sendable(
        &candidates,
        &outputs,
        &DEDUCT,
        &key_types,
        latest,
        |raised| {
            plan_auto_transfer(candidates.clone(), raised, &DEDUCT, &key_types, latest)
                .map(|_| true)
                .map_err(|_| PlatformWalletError::PendingOperationStore("the disk is full".into()))
        },
    );

    assert!(matches!(
        most,
        Err(PlatformWalletError::PendingOperationStore(reason)) if reason == "the disk is full"
    ));
}

/// The last version whose transfers pay `P2pkh` addresses, and the latest, whose transfers pay
/// `P2pqkh` ones and are charged the archive fee.
fn classical() -> &'static PlatformVersion {
    PlatformVersion::get(15).unwrap()
}

/// Candidates of each kind, a recipient the version pays, and the version.
fn accounts() -> Vec<(
    &'static str,
    AutoSelectCandidates,
    PlatformAddress,
    &'static PlatformVersion,
)> {
    let latest = PlatformVersion::latest();
    vec![
        (
            "classical",
            vec![(p2pkh(1), 3 * DASH), (p2pkh(2), 2 * DASH), (p2pkh(3), DASH)],
            p2pkh(0xEE),
            classical(),
        ),
        (
            "dash1q",
            vec![
                (p2pqkh(1), 3 * DASH),
                (p2pqkh(2), 2 * DASH),
                (p2pqkh(3), DASH),
            ],
            p2pqkh(0xEE),
            latest,
        ),
        (
            "mixed",
            vec![
                (p2pkh(1), 2 * DASH),
                (p2pqkh(2), 3 * DASH),
                (p2pkh(3), DASH),
                (p2pqkh(4), DASH / 2),
            ],
            p2pqkh(0xEE),
            latest,
        ),
    ]
}

/// The plan names the inputs the selection chooses, and the fee reserve is what the selection
/// held them to: under `DeductFromInput(0)` input 0 keeps it, and one credit more than the
/// account can send while keeping it is refused.
#[test]
fn should_plan_the_inputs_the_transfer_selects_and_the_fee_it_keeps() {
    for (case, candidates, recipient, version) in accounts() {
        let key_types = ml_dsa_65(&candidates);
        let balances: BTreeMap<_, _> = candidates.iter().copied().collect();
        for amount in [DASH / 4, 2 * DASH + DASH / 2, 5 * DASH] {
            let outputs = BTreeMap::from([(recipient, amount)]);
            let plan =
                plan_auto_transfer(candidates.clone(), &outputs, &DEDUCT, &key_types, version)
                    .unwrap_or_else(|refusal| panic!("{case}, {amount}: {refusal}"));

            let selected = select_auto_inputs_within_limits(
                candidates.clone(),
                &outputs,
                amount,
                &DEDUCT,
                &key_types,
                version,
            )
            .unwrap();
            assert_eq!(plan.inputs, selected, "{case}, {amount}");
            assert_eq!(plan.inputs.values().sum::<Credits>(), amount);

            let (payer, taken) = plan.inputs.iter().next().unwrap();
            assert!(
                balances[payer] - taken >= plan.fee_reserve,
                "{case}, {amount}: input 0 keeps {} of a reserve of {}",
                balances[payer] - taken,
                plan.fee_reserve
            );
            let chosen: BTreeMap<_, _> = plan
                .inputs
                .keys()
                .map(|address| (*address, balances[address]))
                .collect();
            let size =
                selected_transfer_size(&chosen, &outputs, &DEDUCT, &key_types, version).unwrap();
            assert_eq!(
                plan.fee_reserve,
                transfer_admission_reserve(plan.inputs.keys(), outputs.keys(), version)
                    + archive_fee_of_size(size as u64, version),
                "{case}, {amount}"
            );
        }
    }
}

/// The most that can be sent is accepted by the selection, and one credit more is not: under
/// both strategies, for every kind of account.
#[test]
fn should_find_the_most_the_transfer_accepts() {
    for (case, candidates, recipient, version) in accounts() {
        let key_types = ml_dsa_65(&candidates);
        let held: Credits = candidates.iter().map(|(_, balance)| *balance).sum();
        for strategy in [&DEDUCT, &REDUCE] {
            let outputs = BTreeMap::from([(recipient, DASH)]);
            let most = most_sendable(&candidates, &outputs, strategy, &key_types, version);
            let plan_of = |amount| {
                plan_auto_transfer(
                    candidates.clone(),
                    &BTreeMap::from([(recipient, amount)]),
                    strategy,
                    &key_types,
                    version,
                )
            };

            let plan = plan_of(most).unwrap_or_else(|refusal| panic!("{case}: {refusal}"));
            plan_of(most + 1).unwrap_err();
            if strategy == &REDUCE {
                // The recipient pays, so everything held can leave.
                assert_eq!(most, held, "{case}");
            } else {
                assert_eq!(most, held - plan.fee_reserve, "{case}");
            }
        }
    }
}

/// With several outputs, the most is what output 0 can carry beside the others.
#[test]
fn should_find_the_most_the_first_output_carries_beside_the_others() {
    let candidates = vec![(p2pkh(1), 3 * DASH), (p2pkh(2), 2 * DASH)];
    let outputs = BTreeMap::from([(p2pkh(0xE0), DASH / 2), (p2pkh(0xE1), DASH)]);
    let most = most_sendable(
        &candidates,
        &outputs,
        &DEDUCT,
        &BTreeMap::new(),
        classical(),
    );

    let raised = BTreeMap::from([(p2pkh(0xE0), most), (p2pkh(0xE1), DASH)]);
    let plan =
        plan_auto_transfer(candidates, &raised, &DEDUCT, &BTreeMap::new(), classical()).unwrap();
    assert_eq!(most + DASH, 5 * DASH - plan.fee_reserve);
}

/// An account that can fund nothing sends nothing at most.
#[test]
fn should_find_nothing_to_send_from_an_account_that_cannot_pay_the_fee() {
    let candidates = vec![(p2pkh(1), 1_000_000)];
    let outputs = BTreeMap::from([(p2pkh(0xEE), 500_000)]);
    assert_eq!(
        most_sendable(
            &candidates,
            &outputs,
            &DEDUCT,
            &BTreeMap::new(),
            classical()
        ),
        0
    );
    assert_eq!(
        most_sendable(&vec![], &outputs, &DEDUCT, &BTreeMap::new(), classical()),
        0
    );
}

/// Under `[ReduceOutput(0)]` an amount below the fee is refused as well as one above what is
/// held, so an account holding less than twice the fee can still send all it holds.
#[test]
fn should_find_the_most_where_small_amounts_are_refused_too() {
    let latest = PlatformVersion::latest();
    let rich = vec![(p2pqkh(1), DASH)];
    let key_types = ml_dsa_65(&rich);
    let outputs = BTreeMap::from([(p2pqkh(0xEE), DASH)]);
    let fee = plan_auto_transfer(rich, &outputs, &REDUCE, &key_types, latest)
        .unwrap()
        .fee_reserve;
    let held = fee + fee / 2;
    let candidates = vec![(p2pqkh(1), held)];
    let below_the_fee = BTreeMap::from([(p2pqkh(0xEE), fee / 2)]);
    plan_auto_transfer(
        candidates.clone(),
        &below_the_fee,
        &REDUCE,
        &key_types,
        latest,
    )
    .unwrap_err();

    assert_eq!(
        most_sendable(&candidates, &below_the_fee, &REDUCE, &key_types, latest),
        held
    );
}

/// One address can pay for a small transfer where a second input, and its fee, cannot be
/// afforded: the most is what the one address sends, not nothing.
#[test]
fn should_find_the_most_one_input_sends_where_more_inputs_cost_too_much() {
    let latest = PlatformVersion::latest();
    let rich = vec![(p2pqkh(1), DASH)];
    let outputs = BTreeMap::from([(p2pqkh(0xEE), DASH)]);
    let fee = plan_auto_transfer(rich.clone(), &outputs, &REDUCE, &ml_dsa_65(&rich), latest)
        .unwrap()
        .fee_reserve;
    // One address that covers the fee of a single input, and fifteen that hold a little.
    let mut candidates = vec![(p2pqkh(1), fee + fee / 10)];
    candidates.extend((2..17).map(|byte| (p2pqkh(byte), fee / 5)));
    let key_types = ml_dsa_65(&candidates);

    for strategy in [&REDUCE, &DEDUCT] {
        let most = most_sendable(&candidates, &outputs, strategy, &key_types, latest);
        assert!(most > 0, "{strategy:?}");
        let sends = |amount| {
            let raised = BTreeMap::from([(p2pqkh(0xEE), amount)]);
            plan_auto_transfer(candidates.clone(), &raised, strategy, &key_types, latest)
        };
        assert_eq!(sends(most).unwrap().inputs.len(), 1, "{strategy:?}");
        sends(most + 1).unwrap_err();
    }
}

/// An address that holds the fee and a little more sends that little: the amounts below the
/// smallest output the version allows are refused too, and are not taken for too large.
#[test]
fn should_find_the_most_where_it_is_just_above_the_smallest_output() {
    let latest = PlatformVersion::latest();
    let rich = vec![(p2pqkh(1), 2 * DASH)];
    let outputs = BTreeMap::from([(p2pqkh(0xEE), DASH)]);
    let fee = plan_auto_transfer(rich.clone(), &outputs, &DEDUCT, &ml_dsa_65(&rich), latest)
        .unwrap()
        .fee_reserve;
    let candidates = vec![(p2pqkh(1), fee + 600_000)];
    let key_types = ml_dsa_65(&candidates);

    let most = most_sendable(&candidates, &outputs, &DEDUCT, &key_types, latest);

    // A smaller amount is fewer bytes, so the fee kept for it is a little under `fee`.
    assert!((600_000..700_000).contains(&most), "{most}");
    let sends = |amount| {
        let raised = BTreeMap::from([(p2pqkh(0xEE), amount)]);
        plan_auto_transfer(candidates.clone(), &raised, &DEDUCT, &key_types, latest)
    };
    sends(most).unwrap();
    sends(most + 1).unwrap_err();
}

/// Two inputs of different witness kinds, neither of which the largest balance alone or both
/// together can send from: the larger one cannot pay its own fee out of the output, and the
/// smaller one, with the smaller witness, can.
#[test]
fn should_find_the_most_the_input_with_the_smaller_witness_sends_alone() {
    let latest = PlatformVersion::latest();
    let candidates = vec![(p2pqkh(1), 30_000_000), (p2pkh(2), 20_000_000)];
    let key_types = ml_dsa_65(&candidates);
    let outputs = BTreeMap::from([(p2pqkh(0xEE), 1)]);
    let sends = |amount: Credits, strategy: &[AddressFundsFeeStrategyStep]| {
        let outputs = BTreeMap::from([(p2pqkh(0xEE), amount)]);
        plan_auto_transfer(candidates.clone(), &outputs, strategy, &key_types, latest).is_ok()
    };

    let most = most_sendable(&candidates, &outputs, &REDUCE, &key_types, latest);
    assert_eq!(most, 20_000_000);
    assert!(sends(most, &REDUCE));
    assert!(!sends(most + 1, &REDUCE));

    let most = most_sendable(&candidates, &outputs, &DEDUCT, &key_types, latest);
    assert!(most > 0 && most < 20_000_000, "{most}");
    assert!(sends(most, &DEDUCT));
    assert!(!sends(most + 1, &DEDUCT));
}

/// The amount asked for can be planned, so the most is never below it.
#[test]
fn should_find_no_less_than_the_amount_that_can_be_planned() {
    for (name, candidates, recipient, version) in accounts() {
        let key_types = ml_dsa_65(&candidates);
        for strategy in [&DEDUCT, &REDUCE] {
            let outputs = BTreeMap::from([(recipient, DASH)]);
            if plan_auto_transfer(candidates.clone(), &outputs, strategy, &key_types, version)
                .is_err()
            {
                continue;
            }
            let most = most_sendable(&candidates, &outputs, strategy, &key_types, version);
            assert!(most >= DASH, "{name} {strategy:?}: {most}");
        }
    }
}

/// A recipient of a type the version does not have yet is refused with the SDK's typed refusal,
/// as not sent.
#[test]
fn should_refuse_to_plan_an_address_type_the_version_does_not_have() {
    let candidates = vec![(p2pkh(1), 3 * DASH)];
    let recipient = PlatformAddress::P2pqsh([0xEE; 32]);
    let outputs = BTreeMap::from([(recipient, DASH)]);

    let refusal = plan_auto_transfer(
        candidates.clone(),
        &outputs,
        &DEDUCT,
        &BTreeMap::new(),
        classical(),
    )
    .unwrap_err();

    assert!(
        matches!(
            &refusal,
            PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive {
                required,
                network: 15,
                pinned: true,
                cause: None,
                ..
            }) if *required == recipient.initial_protocol_version()
        ),
        "{refusal:?}"
    );
    assert_eq!(refusal.payment_delivery(), PaymentDelivery::NotSent);
    assert!(!refusal.is_retryable());
    assert!(!refusal.is_address_preflight_answer());
    assert_eq!(
        most_sendable(
            &candidates,
            &outputs,
            &DEDUCT,
            &BTreeMap::new(),
            classical()
        ),
        0
    );
}

/// A plan is not offered for outputs the network's structure rules refuse: a `P2pkh` or `P2sh`
/// recipient where the version pays post-quantum ones, or an output below the minimum.
/// The refusal carries the network's consensus code and is classed as not sent.
#[test]
fn should_refuse_to_plan_outputs_the_network_refuses() {
    let latest = PlatformVersion::latest();
    let candidates = vec![(p2pqkh(1), 3 * DASH)];
    let key_types = ml_dsa_65(&candidates);
    let plan = |recipient, amount| {
        plan_auto_transfer(
            candidates.clone(),
            &BTreeMap::from([(recipient, amount)]),
            &DEDUCT,
            &key_types,
            latest,
        )
    };
    let minimum = latest.dpp.state_transitions.address_funds.min_output_amount;

    plan(p2pqkh(0xEE), minimum).unwrap();
    // Another amount can be sent, so that refusal answers a preflight; no amount can be sent to
    // an address of a type no longer credited.
    for (recipient, amount, code, answers_a_preflight) in [
        (p2pkh(0xEE), DASH, 10830, false),
        (PlatformAddress::P2sh([0xEE; 20]), DASH, 10830, false),
        (p2pqkh(0xEE), minimum - 1, 10810, true),
    ] {
        let refusal = plan(recipient, amount).unwrap_err();
        assert_eq!(
            refusal.consensus_error().map(|error| error.code()),
            Some(code),
            "{refusal:?}"
        );
        assert_eq!(refusal.is_address_preflight_answer(), answers_a_preflight);
        assert_eq!(refusal.payment_delivery(), PaymentDelivery::NotSent);
        assert!(!refusal.is_retryable());
    }
    assert_eq!(
        most_sendable(
            &candidates,
            &BTreeMap::from([(p2pkh(0xEE), DASH)]),
            &DEDUCT,
            &key_types,
            latest
        ),
        0
    );
}

#[test]
fn should_refuse_only_a_fee_above_the_limit() {
    refuse_fee_above_limit(10, None).unwrap();
    refuse_fee_above_limit(10, Some(10)).unwrap();
    refuse_fee_above_limit(10, Some(11)).unwrap();
    let refusal = refuse_fee_above_limit(10, Some(9)).unwrap_err();
    assert!(matches!(
        refusal,
        PlatformWalletError::AddressFeeAboveLimit {
            fee_credits: 10,
            max_fee_credits: 9
        }
    ));
    assert_eq!(refusal.payment_delivery(), PaymentDelivery::NotSent);
    assert!(!refusal.is_retryable());
}

/// Signs for `P2pqkh` addresses, and counts what it is asked to sign.
#[derive(Debug, Default)]
struct CountsSignatures(AtomicUsize);

#[async_trait::async_trait]
impl Signer<PlatformAddress> for CountsSignatures {
    async fn sign(&self, _: &PlatformAddress, _: &[u8]) -> Result<BinaryData, dpp::ProtocolError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(dpp::ProtocolError::Generic("signs nothing".into()))
    }

    async fn sign_create_witness(
        &self,
        _: &PlatformAddress,
        _: &[u8],
    ) -> Result<AddressWitness, dpp::ProtocolError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(dpp::ProtocolError::Generic("signs nothing".into()))
    }

    fn can_sign_with(&self, address: &PlatformAddress) -> bool {
        address.is_p2pqkh()
    }
}

/// A wallet whose first `P2pqkh` address holds 5 DASH on a network at 16, on an SDK that has
/// not learned the network's version. It answers the lookup of the candidates and that of the
/// first address alone, which a transfer makes for the nonce of its input.
async fn funded_wallet() -> (PlatformWallet, Vec<PlatformAddress>) {
    full_wallet_on(|addresses| {
        let mut sdk = cold_mock_sdk_on_network_at(16);
        for asked in [addresses, &addresses[..1]] {
            let mut answer = AddressInfos::new();
            for (index, address) in asked.iter().enumerate() {
                answer.insert(
                    *address,
                    (index == 0).then_some(AddressInfo {
                        address: *address,
                        nonce: 0,
                        balance: 5 * DASH,
                    }),
                );
            }
            futures::executor::block_on(async {
                sdk.mock()
                    .expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(
                        asked.iter().copied().collect::<BTreeSet<_>>(),
                        Some(answer),
                    )
                    .await
                    .unwrap();
            });
        }
        sdk
    })
    .await
}

/// The preflight plans what the transfer plans, with or without the seed's stand-in, and the
/// most it reports leaves the fee reserve behind.
#[tokio::test]
async fn should_preflight_the_plan_the_transfer_makes() {
    let (wallet, addresses) = funded_wallet().await;
    let platform = wallet.platform();
    let outputs = BTreeMap::from([(p2pqkh(0xEE), DASH)]);
    let latest = PlatformVersion::latest();
    assert!(platform.sdk.version().protocol_version < latest.protocol_version);

    let preflight = platform
        .preflight_transfer(0, &outputs, &DEDUCT, &SignsP2pqkhOnly)
        .await
        .unwrap();
    let planned = preflight.plan.unwrap();
    // The fee of the network's version, which the SDK learned from the lookup: the archive fee
    // is in it.
    assert!(
        planned.fee_reserve
            > transfer_admission_reserve(planned.inputs.keys(), outputs.keys(), latest)
    );
    let (made, made_at) = platform
        .plan_transfer(0, &outputs, &DEDUCT, &SignsP2pqkhOnly, None)
        .await
        .unwrap();

    assert_eq!(planned, made);
    assert_eq!(made_at, latest.protocol_version);
    assert_eq!(planned.inputs, BTreeMap::from([(addresses[0], DASH)]));
    assert_eq!(preflight.max_sendable, 5 * DASH - planned.fee_reserve);

    // No signer of the caller's signs for a `P2pqkh` address: the wallet's seed does.
    let held = platform
        .preflight_transfer_with_held_p2pqkh(0, &outputs, &DEDUCT, &SignsNothing)
        .await
        .unwrap();
    assert_eq!(held.plan.unwrap(), planned);
    assert_eq!(held.max_sendable, preflight.max_sendable);
}

/// An amount the account cannot fund is the plan's refusal, beside the most that can be sent.
#[tokio::test]
async fn should_report_the_most_beside_a_transfer_that_cannot_be_funded() {
    let (wallet, _) = funded_wallet().await;
    let platform = wallet.platform();
    let outputs = BTreeMap::from([(p2pqkh(0xEE), 6 * DASH)]);

    let preflight = platform
        .preflight_transfer(0, &outputs, &DEDUCT, &SignsP2pqkhOnly)
        .await
        .unwrap();

    preflight.plan.unwrap_err();
    assert!(preflight.max_sendable > 4 * DASH && preflight.max_sendable < 5 * DASH);
}

/// A transfer that would keep more than the limit is refused before anything is signed. At the
/// limit it goes on to the SDK, which this mock does not answer.
#[tokio::test]
async fn should_refuse_a_transfer_above_its_fee_limit_before_signing() {
    let (wallet, addresses) = funded_wallet().await;
    let platform = wallet.platform();
    let outputs = BTreeMap::from([(p2pqkh(0xEE), DASH)]);
    let fee = platform
        .preflight_transfer(0, &outputs, &DEDUCT, &SignsP2pqkhOnly)
        .await
        .unwrap()
        .plan
        .unwrap()
        .fee_reserve;

    let named = BTreeMap::from([(addresses[0], DASH)]);
    for (case, inputs) in [
        ("chosen by the wallet", None),
        ("named by the caller", Some(named)),
    ] {
        let selection = || match &inputs {
            None => InputSelection::Auto,
            Some(named) => InputSelection::Explicit(named.clone()),
        };
        let signer = CountsSignatures::default();
        let refusal = platform
            .transfer_within_fee_limit(
                0,
                selection(),
                outputs.clone(),
                DEDUCT.to_vec(),
                Some(fee - 1),
                None,
                &signer,
            )
            .await
            .unwrap_err();
        assert!(
            matches!(
                refusal,
                PlatformWalletError::AddressFeeAboveLimit { fee_credits, max_fee_credits }
                    if fee_credits == fee && max_fee_credits == fee - 1
            ),
            "{case}: {refusal}"
        );
        assert_eq!(refusal.payment_delivery(), PaymentDelivery::NotSent);
        assert_eq!(signer.0.load(Ordering::SeqCst), 0, "{case}");

        for (signed, limit) in [Some(fee), None].into_iter().enumerate() {
            let passed = platform
                .transfer_within_fee_limit(
                    0,
                    selection(),
                    outputs.clone(),
                    DEDUCT.to_vec(),
                    limit,
                    None,
                    &signer,
                )
                .await
                .unwrap_err();
            assert!(
                !matches!(passed, PlatformWalletError::AddressFeeAboveLimit { .. }),
                "{case}, {limit:?}: {passed}"
            );
            assert_eq!(signer.0.load(Ordering::SeqCst), signed + 1, "{case}");
        }
    }
}

/// Inputs the caller named are held to the fee of the network's version too: the SDK learns it
/// from the lookup of the inputs, before the limit is compared.
#[tokio::test]
async fn should_hold_named_inputs_to_the_fee_of_the_version_the_network_runs() {
    let (wallet, _) = funded_wallet().await;
    let warmed = wallet.platform();
    let outputs = BTreeMap::from([(p2pqkh(0xEE), DASH)]);
    let fee = warmed
        .preflight_transfer(0, &outputs, &DEDUCT, &SignsP2pqkhOnly)
        .await
        .unwrap()
        .plan
        .unwrap()
        .fee_reserve;

    let (wallet, addresses) = funded_wallet().await;
    let cold = wallet.platform();
    let latest = PlatformVersion::latest().protocol_version;
    assert!(cold.sdk.version().protocol_version < latest);
    let signer = CountsSignatures::default();
    let refusal = cold
        .transfer_within_fee_limit(
            0,
            InputSelection::Explicit(BTreeMap::from([(addresses[0], DASH)])),
            outputs,
            DEDUCT.to_vec(),
            Some(fee - 1),
            None,
            &signer,
        )
        .await
        .unwrap_err();

    assert!(
        matches!(
            refusal,
            PlatformWalletError::AddressFeeAboveLimit { fee_credits, .. } if fee_credits == fee
        ),
        "{refusal}"
    );
    assert_eq!(signer.0.load(Ordering::SeqCst), 0);
}

/// Makes every witness a `P2pqkh` one that asks Platform to store its public key.
#[derive(Debug)]
struct StoresItsKey;

#[async_trait::async_trait]
impl Signer<PlatformAddress> for StoresItsKey {
    async fn sign(&self, _: &PlatformAddress, _: &[u8]) -> Result<BinaryData, dpp::ProtocolError> {
        Ok(BinaryData::new(vec![1; 65]))
    }

    async fn sign_create_witness(
        &self,
        _: &PlatformAddress,
        _: &[u8],
    ) -> Result<AddressWitness, dpp::ProtocolError> {
        Ok(AddressWitness::P2pqkh {
            key_type: KeyType::ML_DSA_65,
            public_key: vec![2; ml_dsa_65_sizes::PUBLIC_KEY_SIZE].into(),
            signature: vec![3; ml_dsa_65_sizes::SIGNATURE_SIZE].into(),
            store_public_key: true,
        })
    }

    fn can_sign_with(&self, address: &PlatformAddress) -> bool {
        address.is_p2pqkh()
    }
}

/// Storing an input's public key costs more than the fee the limit was compared with, so a
/// transfer held to a limit refuses a signer that asks for it, and nothing is sent.
#[tokio::test]
async fn should_refuse_a_signer_that_stores_a_key_in_a_transfer_held_to_a_limit() {
    let (wallet, _) = funded_wallet().await;
    let platform = wallet.platform();
    let outputs = BTreeMap::from([(p2pqkh(0xEE), DASH)]);

    let refusal = platform
        .transfer_within_fee_limit(
            0,
            InputSelection::Auto,
            outputs,
            DEDUCT.to_vec(),
            Some(DASH),
            None,
            &StoresItsKey,
        )
        .await
        .unwrap_err();

    assert!(
        refusal.to_string().contains("store an input's public key"),
        "{refusal}"
    );
    assert_eq!(refusal.payment_delivery(), PaymentDelivery::NotSent);
}

/// Signs for no address.
#[derive(Debug)]
struct SignsNothing;

#[async_trait::async_trait]
impl Signer<PlatformAddress> for SignsNothing {
    async fn sign(&self, _: &PlatformAddress, _: &[u8]) -> Result<BinaryData, dpp::ProtocolError> {
        Err(dpp::ProtocolError::Generic("signs nothing".into()))
    }

    async fn sign_create_witness(
        &self,
        _: &PlatformAddress,
        _: &[u8],
    ) -> Result<AddressWitness, dpp::ProtocolError> {
        Err(dpp::ProtocolError::Generic("signs nothing".into()))
    }

    fn can_sign_with(&self, _: &PlatformAddress) -> bool {
        false
    }
}
