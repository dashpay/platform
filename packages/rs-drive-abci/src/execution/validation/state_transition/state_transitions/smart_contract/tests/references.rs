//! What a call or a job pays for the other contracts its documents refer to.

use super::blocks::{padded, MAX_CONTRACT_BYTES};
use super::*;
use crate::execution::validation::state_transition::batch::holds_contract_role;
use crate::platform_types::platform::PlatformStateRef;
use dpp::data_contract::accessors::v0::DataContractV0Setters;
use dpp::data_contract::config::v3::DataContractConfigV3;
use dpp::data_contract::config::DataContractConfig;
use dpp::smart_contract::abi::host::JobRequest;
use dpp::smart_contract::abi::value::Value as GuestValue;
use dpp::tests::fixtures::document_permissions::versioned_role;
use drive_contracts::native::{Denied, Judged};
use std::collections::BTreeMap;

/// Documents that name contracts.
const LINK: &str = "link";
/// How many contracts one of them can name.
const NAMES: usize = 12;
/// How many of them a node may build when a call pays for at least two: those the rest of its
/// credits pay for as well, and the one they do not.
const MOST: usize = 5;

fn with_links(mut contract: DataContract) -> DataContract {
    let properties = (0..NAMES)
        .map(|position| {
            let property = platform_value!({
                "type": "array",
                "byteArray": true,
                "minItems": 32,
                "maxItems": 32,
                "contentMediaType": "application/x.dash.dpp.identifier",
                "refersTo": { "type": "contract" },
                "position": position as u64
            });
            (Value::Text(format!("c{position}")), property)
        })
        .collect();
    let link = platform_value!({
        "type": "object",
        "properties": Value::Map(properties),
        "additionalProperties": false
    });
    contract
        .set_document_schema(LINK, link, true, &mut vec![], PlatformVersion::latest())
        .expect("expected a document type that names contracts");
    contract
}

fn link_to(contract_ids: &[Identifier]) -> Step {
    Step::Ask(HostRequest::CreateDocument {
        document_type: LINK.to_string(),
        properties: contract_ids
            .iter()
            .enumerate()
            .map(|(index, id)| (format!("c{index}"), GuestValue::Identifier(id.to_buffer())))
            .collect(),
        storage_payer: StoragePayer::Call,
    })
}

impl World {
    /// A world whose contract keeps links, and `others` contracts that cost a lot to build.
    async fn with_others(others: usize) -> (Self, Vec<Identifier>) {
        let mut world = Self::without_code().await;
        let mut ids = vec![];
        for _ in 0..others {
            let other = world.register(|contract| padded(contract, MAX_CONTRACT_BYTES - 100));
            ids.push(other.await);
        }
        world.register(with_links).await;
        world.start_running(|_| {}).await;
        (world, ids)
    }

    /// The credits for a run of the code and for building at least two of the others. Nothing runs
    /// as long as its receipt alone takes more than it may cost.
    async fn enough_for_two(
        &self,
        other_id: Identifier,
        runs: impl AsyncFn(Credits) -> bool,
    ) -> Credits {
        let price = self.cost_to_build(other_id);
        let mut max_fee = 2 * price;
        while !runs(max_fee).await {
            max_fee += price;
        }
        max_fee + 2 * price
    }

    /// Runs a script as a job now, and returns its receipt if it ran.
    async fn run_as_job(&self, steps: &[Step], max_fee: Credits) -> Option<ContractReceipt> {
        let job = JobRequest {
            max_fee,
            ..self.job(steps)
        };
        let job_id = self.schedule(job).await;
        self.forget_contracts();
        self.pass(HOUR_MS);
        self.block(vec![]);
        self.job_receipt(job_id, 0, 1)
    }

    /// Forgets the contracts, as a node that starts does.
    fn forget_contracts(&self) {
        self.platform.drive.cache.data_contracts.clear();
    }

    /// How many of these contracts the node built since it forgot them.
    fn built(&self, contract_ids: &[Identifier]) -> usize {
        let cache = &self.platform.drive.cache.data_contracts;
        contract_ids
            .iter()
            .filter(|id| cache.get(id.to_buffer(), false).is_some())
            .count()
    }
}

#[tokio::test]
async fn should_build_no_more_contracts_than_a_call_pays_for() {
    let (world, others) = World::with_others(NAMES).await;
    // The contract that runs, which nobody has to read again.
    let own = [world.id(); NAMES];
    let call = async |max_fee, steps: &[Step]| {
        world
            .call(ContractMethodCall {
                max_fee,
                ..run(steps)
            })
            .await
    };
    let max_fee = world
        .enough_for_two(others[0], async |max_fee| {
            matches!(
                call(max_fee, &[link_to(&own)]).await.result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            )
        })
        .await;
    world.forget_contracts();
    let failure = call(max_fee, &[link_to(&others)]).await.failure();
    assert_eq!(failure, ContractCallFailure::OutOfFee);
    let built = world.built(&others);
    assert!((2..=MOST).contains(&built), "{built}");
}

#[tokio::test]
async fn should_build_no_more_contracts_than_a_job_pays_for() {
    let (world, others) = World::with_others(NAMES).await;
    world.fund(MAX_FEE).await;
    // The contract that runs, which nobody has to read again.
    let own = [world.id(); NAMES];
    let max_fee = world
        .enough_for_two(others[0], async |max_fee| {
            let receipt = world.run_as_job(&[link_to(&own)], max_fee).await;
            receipt.is_some_and(|receipt| {
                matches!(receipt.v0().outcome, ContractCallOutcome::Succeeded { .. })
            })
        })
        .await;
    let receipt = world
        .run_as_job(&[link_to(&others)], max_fee)
        .await
        .expect("expected the job to run");
    assert_eq!(
        receipt.v0().outcome,
        ContractCallOutcome::Failed {
            failure: ContractCallFailure::OutOfFee
        }
    );
    let built = world.built(&others);
    assert!((2..=MOST).contains(&built), "{built}");
}

#[tokio::test]
async fn should_pay_once_for_a_contract_a_document_names_twice() {
    let (world, others) = World::with_others(1).await;
    let price = world.cost_to_build(others[0]);
    let fee = async |names: usize| {
        let link = link_to(&vec![others[0]; names]);
        world.call(run(&[link])).await.processing_fee()
    };
    let once = fee(1).await;
    let again = fee(2).await - once;
    assert!(again < price / 2, "{again} of {price}");
}

/// A role held by whoever has a document of any of several types.
const CREW: &str = "crew";
const RANKS: usize = 4;

fn with_crew(mut contract: DataContract) -> DataContract {
    let platform_version = PlatformVersion::latest();
    let rank = |index: usize| format!("rank{index}");
    let ranks: Vec<_> = (0..RANKS)
        .map(|index| {
            serde_json::json!({
                "documentType": rank(index),
                "findBy": { "identityId": "$actorId" }
            })
        })
        .collect();
    let role = versioned_role(serde_json::json!({ "anyOf": ranks }));
    let role = serde_json::from_value(role).expect("expected a role");
    contract.set_config(DataContractConfig::V3(DataContractConfigV3 {
        roles: BTreeMap::from([(CREW.to_string(), role)]),
        ..Default::default()
    }));
    let schema = platform_value!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": true,
        "properties": {
            "identityId": {
                "type": "array",
                "byteArray": true,
                "minItems": 32,
                "maxItems": 32,
                "contentMediaType": "application/x.dash.dpp.identifier",
                "position": 0
            }
        },
        "required": ["identityId"],
        "indices": [{
            "name": "byIdentity",
            "properties": [{ "identityId": "asc" }],
            "unique": true
        }],
        "additionalProperties": false
    });
    for index in 0..RANKS {
        contract
            .set_document_schema(
                &rank(index),
                schema.clone(),
                true,
                &mut vec![],
                platform_version,
            )
            .expect("expected a document type");
    }
    contract
}

#[tokio::test]
async fn should_read_no_further_for_a_role_than_the_call_pays_for() {
    let mut world = World::without_code().await;
    world.register(with_crew).await;
    let state = world.platform.state.load();
    let platform = PlatformStateRef {
        drive: &world.platform.drive,
        state: &state,
        config: &world.platform.config,
    };
    let block_info = BlockInfo::default_with_time(world.now_ms.get());
    let ask = |left: Credits| -> Judged<Option<bool>> {
        holds_contract_role(
            &world.contract,
            &format!("@{CREW}"),
            world.user.id(),
            left,
            &platform,
            &block_info,
            None,
            PlatformVersion::latest(),
        )
        .expect("expected an answer")
    };

    let all = ask(Credits::MAX);
    assert!(matches!(all.result, Ok(Some(false))));
    let one = all.fee.processing_fee / RANKS as Credits;
    let stopped = ask(one / 2);
    assert!(matches!(stopped.result, Err(Denied::TooExpensive)));
    let read = stopped.fee.processing_fee;
    assert!(read < 2 * one, "{read} of {}", all.fee.processing_fee);
}
