use super::config::Config;
use dash_sdk::platform::{Fetch, FetchMany, LimitQuery};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::platform_value::string_encoding::Encoding;
use dpp::prelude::{DataContract, Identifier};
use drive_proof_verifier::types::DataContractHistory;

/// Given some dummy data contract ID, when I fetch data contract, I get None because it doesn't exist.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn test_data_contract_read_not_found() {
    super::common::setup_logs();

    pub const DATA_CONTRACT_ID_BYTES: [u8; 32] = [1; 32];
    let id = Identifier::from_bytes(&DATA_CONTRACT_ID_BYTES).expect("parse identity id");

    let cfg = Config::new();
    let sdk = cfg.setup_api("test_data_contract_read_not_found").await;

    let result = DataContract::fetch(&sdk, id).await;

    assert!(matches!(result, Ok(None)), "result: {:?}", result);
}

/// Given some existing data contract ID, when I fetch data contract, I get the data contract.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn test_data_contract_read() {
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    let cfg = Config::new();
    let id = cfg.existing_data_contract_id;

    let sdk = cfg.setup_api("test_data_contract_read").await;

    let result = DataContract::fetch_by_identifier(&sdk, id).await;

    assert!(matches!(result, Ok(Some(_))), "result: {:?}", result);
    assert_eq!(result.unwrap().unwrap().id(), id);
}

/// Given existing and non-existing data contract IDs, when I fetch them, I get exitingthe data contract.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn test_data_contracts_1_ok_1_nx() {
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    let cfg = Config::new();
    let id = cfg.existing_data_contract_id;
    let nx_id = Identifier::from_bytes(&[1; 32]).expect("parse identity id");
    let ids = [id, nx_id];

    let sdk = cfg.setup_api("test_data_contracts_1_ok_1_nx").await;

    let result = DataContract::fetch_by_identifiers(&sdk, ids)
        .await
        .expect("fetch many data contracts");

    assert!(!result.is_empty());
    // existing one
    assert_eq!(
        id,
        result
            .get(&id)
            .expect("found in result")
            .as_ref()
            .expect("exists")
            .id(),
        "existing data contract id match"
    );
    // not existing one
    assert!(
        result.get(&nx_id).expect("found in result").is_none(),
        "proof of non-existence failed"
    );
}

/// Given two non-existing data contract IDs, I get None for both.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn test_data_contracts_2_nx() {
    let cfg = Config::new();
    let nx_id_1 = Identifier::from_bytes(&[0; 32]).expect("parse identity id");
    let nx_id_2 = Identifier::from_bytes(&[1; 32]).expect("parse identity id");
    let ids = vec![nx_id_1, nx_id_2];

    let sdk = cfg.setup_api("test_data_contracts_2_nx").await;

    let result = DataContract::fetch_many(&sdk, ids)
        .await
        .expect("fetch many data contracts");

    assert!(
        result.get(&nx_id_1).expect("found in result").is_none(),
        "proof of non-existence 1 failed"
    );
    assert!(
        result.get(&nx_id_2).expect("found in result").is_none(),
        "proof of non-existence 2 failed"
    );
}

/// Given some existing historical data contract ID, when I fetch the data contract history, I get it.
///
///
/// ## Setup
///
/// On the same network, run the funded Platform Test Suite case that publishes and
/// updates a contract with history enabled. Temporarily print the hex value
/// of `published.id()` in `packages/rs-test-suite/src/cases/contracts.rs`
/// after publication and use it as the identifier below.
///
/// ```bash
/// yarn test:suite --exact contracts::should_update_a_data_contract_and_keep_its_history
/// ```
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
#[cfg_attr(
    not(feature = "offline-testing"),
    ignore = "This test requires special procedure to regenerate test vectors"
)]
async fn test_data_contract_history_read() {
    let cfg = Config::new();
    let id = Identifier::from_string(
        "eacc9ceb6c11ee1ae82afb5590d78d686f43bc0f0e0cd65de1e23c150e41f97f",
        Encoding::Hex,
    )
    .unwrap();

    let sdk = cfg.setup_api("test_data_contract_history_read").await;

    let result = DataContractHistory::fetch(&sdk, LimitQuery::from((id, 10))).await;

    assert!(matches!(result, Ok(Some(_))), "result: {:?}", result);
    let (_, contract) = result
        .expect("request should succeed")
        .expect("data contract should exist")
        .into_iter()
        .next()
        .expect("data contract");
    assert_eq!(contract.id(), id);
}
