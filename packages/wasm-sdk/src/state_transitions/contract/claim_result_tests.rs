//! The shapes `contractClaimFees` gives what a claim's wait proved in: a pot paid out whole as
//! `ContractWholePotClaimResult` declares it, and the state of a shared owner pot as
//! `ContractSharedOwnerPotClaimResult` does, with the fields of the pot's last claim left out
//! when the pot was never paid out whole. Which of the two a claim is is the Rust SDK's to
//! say: the binding gives the one it is handed.

use super::*;
use dash_sdk::dpp::data_contract::config::fee_shares::{
    ContractFeeShareClaimState, ContractFeeShareHolding,
};
use dash_sdk::dpp::data_contract::document_type::action_fees::ContractFeePotLastClaim;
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
    claim_result_to_js(&ContractFeeClaimResult::SharedOwnerPot(claim))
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
    // No amount paid is given, on the pot or beside the holding.
    for stated in ["claimed", "paid", "amount"] {
        assert!(!has(&shared, stated), "{stated}");
        assert!(!has(&result, stated), "{stated}");
    }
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

/// A pot paid out whole, the moderators pot of any contract or the owner pot of one without
/// fee shares, keeps the shape it had before fee shares: the three fields of its last claim
/// always set, the balance of every recipient, and no `sharedOwnerPot`, which is what tells
/// the two results apart.
#[wasm_bindgen_test]
fn should_give_a_pot_paid_out_whole_without_the_state_of_a_shared_pot() {
    let recipient: Identifier = [4; 32].into();
    let claimed = ClaimedContractFees {
        contract_id: [1; 32].into(),
        pot: ContractFeePot::Moderators,
        last_claim: ContractFeePotLastClaim {
            epoch_index: 7,
            time_ms: 1_700_000_600_000,
            claimant_id: CLAIMANT.into(),
        },
        remaining_credits: 2,
        balances: BTreeMap::from([(CLAIMANT.into(), 9_000_000), (recipient, u64::MAX)]),
    };

    let result: JsValue = claim_result_to_js(&ContractFeeClaimResult::WholePot(claimed))
        .expect("expected the result to be built")
        .into();

    assert_eq!(
        get(&result, "pot").as_string().as_deref(),
        Some("moderators")
    );
    assert_eq!(get(&result, "lastClaimEpoch").as_f64(), Some(7.0));
    assert_bigint(get(&result, "lastClaimTimeMs"), "1700000600000");
    assert!(get(&result, "lastClaimantId").is_object());
    assert_bigint(get(&result, "remainingCredits"), "2");
    assert!(!has(&result, "sharedOwnerPot"));
    let balances: js_sys::Map = get(&result, "balances").unchecked_into();
    assert_eq!(balances.size(), 2);
    let balance_of = |identity: Identifier| {
        balances.get(&JsValue::from_str(
            &IdentifierWasm::from(identity).to_base58(),
        ))
    };
    assert_bigint(balance_of(CLAIMANT.into()), "9000000");
    // The largest amount of credits, exactly.
    assert_bigint(balance_of(recipient), "18446744073709551615");
}

/// What the wait established is passed on as it is, `notEstablished` included: a claim whose
/// answer carried no receipt in the proved block is given as the state of the pot, never as a
/// payout.
#[wasm_bindgen_test]
fn should_pass_on_a_payout_the_wait_did_not_establish() {
    let result = result(SharedOwnerPotClaim {
        state: state(None, None),
        payout: SharedOwnerPotPayout::NotEstablished,
    });

    let shared = get(&result, "sharedOwnerPot");
    assert_eq!(
        get(&shared, "payout").as_string().as_deref(),
        Some("notEstablished")
    );
    assert!(!has(&shared, "holding"));
    // The claimant's balance, alone.
    let balances: js_sys::Map = get(&result, "balances").unchecked_into();
    assert_eq!(balances.size(), 1);
    assert_bigint(
        balances.get(&JsValue::from_str(
            &IdentifierWasm::from(Identifier::from(CLAIMANT)).to_base58(),
        )),
        "9000000",
    );
}
