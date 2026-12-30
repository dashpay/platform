//! The shape `contractClaimFees` gives the state of a shared owner pot in: what
//! `ContractSharedOwnerPotClaimResult` declares, with the fields of the pot's last claim left
//! out when the pot was never paid out whole.

use super::*;
use dash_sdk::dpp::data_contract::config::fee_shares::{
    ContractFeeShareClaimState, ContractFeeShareHolding,
};
use dash_sdk::dpp::data_contract::document_type::action_fees::ContractFeePotLastClaim;
use dash_sdk::platform::transition::contract_fee_claim::{
    SharedOwnerPotClaim, SharedOwnerPotPayout,
};
use js_sys::{BigInt, Reflect};
use wasm_bindgen::JsCast;
use wasm_bindgen_test::wasm_bindgen_test;

const CLAIMANT: [u8; 32] = [3; 32];

fn state(
    holding: Option<ContractFeeShareHolding>,
    last_claim: Option<ContractFeePotLastClaim>,
) -> ContractFeeShareClaimState {
    ContractFeeShareClaimState {
        contract_id: [1; 32].into(),
        claimant_id: CLAIMANT.into(),
        balance: 9_000_000,
        holding,
        pot_credits: 5_145_000,
        paid_out: u128::from(u64::MAX) + 1,
        owed: 0,
        last_claim,
    }
}

fn result(claim: SharedOwnerPotClaim) -> JsValue {
    shared_owner_pot_claim_result(&claim)
        .expect("expected the result to be built")
        .into()
}

fn get(target: &JsValue, key: &str) -> JsValue {
    Reflect::get(target, &key.into()).unwrap()
}

fn has(target: &JsValue, key: &str) -> bool {
    Reflect::has(target, &key.into()).unwrap()
}

fn assert_bigint(value: JsValue, decimal: &str) {
    assert!(value.is_bigint(), "{value:?} is not a bigint");
    let written = value.unchecked_into::<BigInt>().to_string(10).unwrap();
    assert_eq!(String::from(written), decimal);
}

/// A contract usually declares its fee shares before its owner pot was ever paid out whole.
/// The pot then has no last claim, and the three fields of one are not on the result at all:
/// the type declares them optional for this result, and a caller that tells the two results
/// apart by `sharedOwnerPot` never reads them as present.
#[wasm_bindgen_test]
fn should_leave_out_the_last_claim_of_a_shared_owner_pot_that_was_never_paid_out_whole() {
    let result = result(SharedOwnerPotClaim {
        state: state(
            Some(ContractFeeShareHolding {
                shares: 600_000,
                settled_index: 12,
                unclaimed: 0,
            }),
            None,
        ),
        payout: SharedOwnerPotPayout::Holding,
    });

    for absent in ["lastClaimEpoch", "lastClaimTimeMs", "lastClaimantId"] {
        assert!(!has(&result, absent), "{absent} must not be set");
    }
    assert_eq!(get(&result, "pot").as_string().as_deref(), Some("owner"));
    assert_bigint(get(&result, "remainingCredits"), "5145000");

    let shared = get(&result, "sharedOwnerPot");
    assert!(shared.is_object());
    assert_eq!(
        get(&shared, "payout").as_string().as_deref(),
        Some("holding")
    );
    // No amount paid is given.
    assert!(!has(&shared, "claimed"));
    let holding = get(&shared, "holding");
    assert_eq!(get(&holding, "shares").as_f64(), Some(600_000.0));
    assert_bigint(get(&holding, "settledIndex"), "12");
    assert_bigint(get(&shared, "owed"), "0");
    // Above 64 bits, exactly.
    assert_bigint(get(&shared, "paidOut"), "18446744073709551616");
}

/// A pot that was paid out whole carries that payout, which names its claimant and the time
/// of its block: with `wholePotOrHolding` it is what a caller shows for a claim whose payout
/// the proof leaves open. A claimant without a holding has no `holding`.
#[wasm_bindgen_test]
fn should_give_the_last_whole_pot_payout_beside_a_payout_the_proof_leaves_open() {
    let result = result(SharedOwnerPotClaim {
        state: state(
            None,
            Some(ContractFeePotLastClaim {
                epoch_index: 7,
                time_ms: 1_700_000_600_000,
                claimant_id: CLAIMANT.into(),
            }),
        ),
        payout: SharedOwnerPotPayout::WholePotOrHolding,
    });

    assert_eq!(get(&result, "lastClaimEpoch").as_f64(), Some(7.0));
    assert_bigint(get(&result, "lastClaimTimeMs"), "1700000600000");
    assert!(get(&result, "lastClaimantId").is_object());
    let shared = get(&result, "sharedOwnerPot");
    assert_eq!(
        get(&shared, "payout").as_string().as_deref(),
        Some("wholePotOrHolding")
    );
    assert!(!has(&shared, "holding"));
}

#[wasm_bindgen_test]
fn should_name_every_payout_as_the_typescript_type_has_it() {
    for (payout, name) in [
        (SharedOwnerPotPayout::Holding, "holding"),
        (SharedOwnerPotPayout::WholePotOrHolding, "wholePotOrHolding"),
        (SharedOwnerPotPayout::NotEstablished, "notEstablished"),
    ] {
        assert_eq!(shared_owner_pot_payout_name(payout), name);
    }
}
