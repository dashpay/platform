use serde_json::json;

use super::*;

const ID: [u8; 32] = [7; 32];

fn id() -> String {
    Identifier::from(ID).to_string(Encoding::Base58)
}

fn contract(version: u32) -> Value {
    json!({ "$formatVersion": "1", "id": id(), "version": version, "documentSchemas": {} })
}

fn stored(version: u32) -> Option<StoredContract> {
    Some(StoredContract {
        version,
        on_this_network: true,
    })
}

fn plan(
    contract: &Value,
    stored: Option<StoredContract>,
    minimum_version: u32,
) -> WalletResult<ContractSavePlan> {
    plan_contract_save(
        &contract.to_string(),
        Identifier::from(ID),
        stored,
        minimum_version,
    )
}

fn refusal(contract: &Value, stored: Option<StoredContract>, minimum_version: u32) -> String {
    plan(contract, stored, minimum_version)
        .unwrap_err()
        .to_string()
}

fn name(sections: Value) -> String {
    let mut fetched = contract(1);
    for (key, value) in sections.as_object().unwrap() {
        fetched[key.as_str()] = value.clone();
    }
    plan(&fetched, None, 0).unwrap().default_name
}

#[test]
fn should_compare_the_fetched_version_with_the_stored_one() {
    let cases = [
        (2, None, ContractSaveChange::Added),
        (2, stored(1), ContractSaveChange::Updated),
        // A row that records no version.
        (2, stored(0), ContractSaveChange::Updated),
        (2, stored(2), ContractSaveChange::Unchanged),
        (2, stored(3), ContractSaveChange::KeptNewer),
    ];
    for (version, stored, change) in cases {
        let plan = plan(&contract(version), stored, 0).unwrap();
        assert_eq!((plan.change, plan.version), (change, version), "{stored:?}");
    }
}

#[test]
fn should_refuse_a_contract_older_than_the_version_asked_for() {
    for row in [None, stored(1), stored(2), stored(5)] {
        let message = refusal(&contract(2), row, 3);
        assert!(message.contains("older than version 3"), "{message}");
    }
    assert!(plan(&contract(3), stored(2), 3).is_ok());
}

#[test]
fn should_refuse_to_take_over_a_row_of_another_network() {
    let other = Some(StoredContract {
        version: 1,
        on_this_network: false,
    });
    let message = refusal(&contract(2), other, 0);
    assert!(message.contains("another network"), "{message}");
}

#[test]
fn should_refuse_a_contract_it_cannot_identify() {
    let mut other_id = contract(1);
    other_id["id"] = json!(Identifier::from([8; 32]).to_string(Encoding::Base58));
    assert!(refusal(&other_id, None, 0).contains("The fetch returned contract"));

    let mut no_id = contract(1);
    no_id.as_object_mut().unwrap().remove("id");
    assert!(refusal(&no_id, None, 0).contains("carries no id"));

    for version in [json!(null), json!("1"), json!(-1), json!(1.5), json!(true)] {
        let mut no_version = contract(1);
        no_version["version"] = version;
        assert!(refusal(&no_version, None, 0).contains("carries no version"));
    }

    assert!(refusal(&json!([1, 2]), None, 0).contains("not a JSON object"));
}

#[test]
fn should_name_a_contract_after_its_token_its_documents_or_its_id() {
    let coin = json!({ "conventions": { "localizations": {
        "en": { "singularForm": "Coin", "pluralForm": "Coins" }
    } } });

    assert_eq!(
        name(json!({ "tokens": { "0": coin } })),
        "Coin Token Contract"
    );
    assert_eq!(name(json!({ "tokens": { "0": {} } })), "Token Contract");
    assert_eq!(
        name(json!({ "documentSchemas": { "post": {}, "note": {} }, "tokens": { "0": coin } })),
        "Contract with note"
    );
    let by_id = format!("Contract {}...", &id()[..8]);
    assert_eq!(name(json!({ "tokens": { "0": coin, "1": coin } })), by_id);
    assert_eq!(name(json!({})), by_id);
}
