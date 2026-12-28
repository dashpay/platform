//! A document type names at most `max_referenced_contracts_per_document` other contracts from
//! protocol version 16: creating and updating a contract check it, reading one does not.

use super::find_by_index::{register, update_registered};
use super::*;
use dpp::platform_value::string_encoding::Encoding;
use drive::util::test_helpers::setup_contract;

/// A contract with one permanent document type, `note`.
const NOTES_CONTRACT_PATH: &str = "tests/supporting_files/contract/reference-validation/reference-validation-contract-permanent-doc-foreign.json";

fn limit() -> usize {
    usize::from(
        PlatformVersion::latest()
            .system_limits
            .max_referenced_contracts_per_document
            .expect("the latest version limits the contracts a type names"),
    )
}

/// A contract whose `reader` references a note of each of `count` other contracts, all in state.
fn reader_of(owner: &Owner, count: usize, platform_version: &PlatformVersion) -> Value {
    let properties: serde_json::Map<String, Value> = (0..count)
        .map(|index| {
            let id = Identifier::from([0x40 + index as u8; 32]);
            setup_contract(
                &owner.platform.drive,
                NOTES_CONTRACT_PATH,
                Some(id.to_buffer()),
                None,
                None::<fn(&mut DataContract)>,
                None,
                Some(platform_version),
            );
            (
                format!("note{index}"),
                json!({
                    "type": "array",
                    "byteArray": true,
                    "minItems": 32,
                    "maxItems": 32,
                    "contentMediaType": "application/x.dash.dpp.identifier",
                    "position": index,
                    "refersTo": {
                        "type": "permanentDocument",
                        "contractId": id.to_string(Encoding::Base58),
                        "documentType": "note"
                    }
                }),
            )
        })
        .collect();
    json!({
        "$formatVersion": "1",
        "id": Identifier::from([1; 32]).to_string(Encoding::Base58),
        "ownerId": Identifier::from([2; 32]).to_string(Encoding::Base58),
        "version": 1,
        "documentSchemas": {
            "reader": {
                "type": "object",
                "properties": properties,
                "additionalProperties": false
            }
        }
    })
}

#[tokio::test]
async fn should_register_a_type_naming_as_many_other_contracts_as_the_limit_and_no_more() {
    let version = PlatformVersion::latest();
    let owner = owner_at(version.protocol_version);
    let contract = reader_of(&owner, limit(), version);
    let (outcome, _) = register(&owner, contract, 1, version).await;
    assert_executed(&outcome, "as many other contracts as the limit");

    let contract = reader_of(&owner, limit() + 1, version);
    let (outcome, _) = register(&owner, contract, 2, version).await;
    assert_paid_contract_structure_error(
        &outcome,
        &format!("names {} other contracts", limit() + 1),
        2,
    );
}

/// A contract registered before the limit reads as it did, as a client reopening it reads it,
/// and is refused when it is updated.
#[tokio::test]
async fn should_reopen_a_contract_over_the_limit_registered_at_15_but_refuse_an_update() {
    let version = PlatformVersion::get(15).expect("protocol version 15");
    let owner = owner_at(version.protocol_version);
    let contract = reader_of(&owner, limit() + 1, version);
    let (outcome, id) = register(&owner, contract, 1, version).await;
    assert_executed(&outcome, "protocol version 15 has no limit");
    assert_paid_contract_structure_error(
        &update_registered(&owner, id).await,
        &format!("names {} other contracts", limit() + 1),
        2,
    );
}
