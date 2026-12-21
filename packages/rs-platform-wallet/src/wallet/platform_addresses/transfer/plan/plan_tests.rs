use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};

use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dpp::address_funds::{AddressFundsFeeStrategyStep, AddressWitness, PlatformAddress};
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::KeyType;
use dpp::platform_value::BinaryData;
use dpp::version::PlatformVersion;

use super::*;
use crate::error::PaymentDelivery;
use crate::test_support::cold_mock_sdk_on_network_at;
use crate::wallet::platform_addresses::transfer::p2pqkh_auto_select_tests::{
    wallet_on, SignsP2pqkhOnly,
};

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
            let most = max_sendable(&candidates, &outputs, strategy, &key_types, version);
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
    let most = max_sendable(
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
        max_sendable(
            &candidates,
            &outputs,
            &DEDUCT,
            &BTreeMap::new(),
            classical()
        ),
        0
    );
    assert_eq!(
        max_sendable(&vec![], &outputs, &DEDUCT, &BTreeMap::new(), classical()),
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
async fn funded_wallet() -> (PlatformAddressWallet, Vec<PlatformAddress>) {
    wallet_on(|addresses| {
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
    let (platform, addresses) = funded_wallet().await;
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
    let made = platform
        .plan_transfer(0, &outputs, &DEDUCT, &SignsP2pqkhOnly, None)
        .await
        .unwrap();

    assert_eq!(planned, made);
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
    let (platform, _) = funded_wallet().await;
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
    let (platform, addresses) = funded_wallet().await;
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
