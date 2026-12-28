//! How little a call that cannot pay for one request leaves the rest of its block to pay.

use super::*;
use crate::rpc::core::MockCoreRPCLike as Rpc;
use dpp::document::document_methods::DocumentMethodsV0;
use dpp::document::{Document, DocumentV0};
use dpp::smart_contract::abi::value::Value as GuestValue;
use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::util::hash::hash_double;

/// Units for a call that only asks the host for one thing.
const FEW_UNITS: u64 = 5_000_000;
/// Units for the call that wants its place in the block as well.
const FEWEST_UNITS: u64 = 1_000_000;
/// Credits for any call.
const ENOUGH: Credits = 100_000_000_000;

fn identifier(position: usize) -> serde_json::Value {
    serde_json::json!({
        "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
        "contentMediaType": "application/x.dash.dpp.identifier", "position": position
    })
}

fn hash(position: usize) -> serde_json::Value {
    serde_json::json!({
        "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32, "position": position
    })
}

fn with_types(mut contract: DataContract, schemas: Vec<(&str, serde_json::Value)>) -> DataContract {
    let platform_version = PlatformVersion::latest();
    for (name, schema) in schemas {
        contract
            .set_document_schema(
                name,
                Value::from(schema),
                true,
                &mut vec![],
                platform_version,
            )
            .expect("expected a document type");
    }
    contract
}

fn create(document_type: &str, properties: Vec<(String, GuestValue)>) -> Step {
    Step::Ask(HostRequest::CreateDocument {
        document_type: document_type.to_string(),
        properties: properties.into_iter().collect(),
        storage_payer: StoragePayer::Call,
    })
}

fn cheap(step: &Step, max_fee: Credits) -> ContractMethodCall {
    ContractMethodCall {
        max_units: FEW_UNITS,
        max_fee,
        ..run(std::slice::from_ref(step))
    }
}

impl World {
    async fn with_document_types(schemas: Vec<(&str, serde_json::Value)>) -> Self {
        let mut world = Self::without_code().await;
        world
            .register(|contract| with_types(contract, schemas))
            .await;
        world.start_running(|_| {}).await;
        world
    }

    /// Runs calls of the user in one block that has room for `room` credits of work, and forgets
    /// the block.
    pub(super) async fn dropped_block(
        &self,
        calls: Vec<ContractMethodCall>,
        room: Option<Credits>,
    ) -> Vec<StateTransitionExecutionResult> {
        let mut platform_version = PlatformVersion::latest().clone();
        if let Some(room) = room {
            platform_version
                .system_limits
                .smart_contracts
                .as_mut()
                .expect("expected limits")
                .call
                .max_processing_fee_per_block = room;
        }
        let first_nonce = self.user.next_contract_nonce.get();
        let mut transitions = vec![];
        for call in calls {
            let call = self.act(&self.user, SmartContractAction::Call(call)).await;
            transitions.push(call.serialize_to_bytes().expect("expected to serialize"));
        }
        self.user.next_contract_nonce.set(first_nonce);
        let state = self.platform.state.load();
        let block_info = BlockInfo {
            time_ms: self.now_ms.get() + SECOND_MS,
            height: state.last_committed_block_height() + 1,
            core_height: 42,
            epoch: Default::default(),
        };
        let transaction = self.platform.drive.grove.start_transaction();
        self.platform
            .process_raw_state_transitions(
                transitions.as_slice(),
                &state,
                &block_info,
                &transaction,
                &platform_version,
                true,
                None,
            )
            .expect("expected to propose a block")
            .into_execution_results()
    }

    /// What a call pays for the work of a step it can pay for.
    async fn work_of(&self, step: &Step) -> Credits {
        let results = self.dropped_block(vec![cheap(step, ENOUGH)], None).await;
        let StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } = &results[0]
        else {
            panic!("expected a call that succeeds, got {:?}", results[0]);
        };
        fee_result.processing_fee
    }

    /// The least a call may cost for it to run at all, and at most `margin` more.
    async fn least_fee(&self, step: &Step, margin: Credits) -> Credits {
        let (mut too_little, mut enough) = (0, ENOUGH);
        while enough - too_little > margin {
            let max_fee = (too_little + enough) / 2;
            let results = self.dropped_block(vec![cheap(step, max_fee)], None).await;
            match results[0] {
                StateTransitionExecutionResult::UnpaidConsensusError(_) => too_little = max_fee,
                _ => enough = max_fee,
            }
        }
        enough
    }

    /// Asserts that a call that cannot pay for `step` leaves another call its place in a block
    /// without the room for that step. `other` is a step as large that does none of its work.
    pub(super) async fn assert_leaves_room(&self, step: &Step, other: &Step) {
        let (work, other_work) = (self.work_of(step).await, self.work_of(other).await);
        assert!(work > 2 * other_work, "{work} and {other_work}");
        let max_fee = self.least_fee(step, (work - other_work) / 8).await;
        let room = (work + other_work) / 2;
        let next = ContractMethodCall {
            max_units: FEWEST_UNITS,
            ..run(&[])
        };
        let results = self
            .dropped_block(vec![cheap(step, max_fee), next], Some(room))
            .await;
        assert!(
            matches!(
                results[0],
                StateTransitionExecutionResult::PaidConsensusError { .. }
            ),
            "expected a call that fails, got {:?}",
            results[0]
        );
        assert!(
            !matches!(results[1], StateTransitionExecutionResult::NotExecuted(_)),
            "a call that cannot pay {work} left no room in a block for {room}"
        );
    }
}

#[tokio::test]
async fn should_not_delete_what_it_consumes_when_the_call_cannot_pay_for_it() {
    const COUPON: &str = "coupon";
    const REDEMPTION: &str = "redemption";
    const GLANCE: &str = "glance";
    /// A list may name 256.
    const COUPONS: usize = 16;
    /// Of 16 entries each.
    const LISTS: usize = 4;

    let mut coupon_properties = serde_json::Map::new();
    coupon_properties.insert("key".to_string(), identifier(0));
    coupon_properties.insert(
        "tags".to_string(),
        serde_json::json!({
            "type": "array",
            "maxItems": 16,
            "items": { "type": "string", "minLength": 1, "maxLength": 16 },
            "position": 1
        }),
    );
    let mut required = vec!["key".to_string(), "tags".to_string()];
    let mut indices = vec![serde_json::json!({
        "name": "byKey", "properties": [{ "key": "asc" }], "unique": true
    })];
    for list in 0..LISTS {
        let part = format!("part{list}");
        coupon_properties.insert(
            part.clone(),
            serde_json::json!({
                "type": "u32", "position": 2 + list
            }),
        );
        indices.push(serde_json::json!({
            "name": format!("byTag{list}"),
            "properties": [{ "tags": "asc" }, { part.clone(): "asc" }]
        }));
        required.push(part);
    }
    let coupon = serde_json::json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": "onlyWhenConsumed",
        "properties": coupon_properties,
        "required": required,
        "indices": indices,
        "additionalProperties": false
    });
    let naming = |consume: bool| {
        let mut item = identifier(0);
        item.as_object_mut().expect("an object").remove("position");
        item["refersTo"] = serde_json::json!({
            "type": "deletableDocument",
            "documentType": COUPON,
            "findBy": { "key": "." },
            "where": { "$ownerId": "$ownerId" }
        });
        if consume {
            item["refersTo"]["consume"] = true.into();
        }
        serde_json::json!({
            "type": "object",
            "documentsMutable": false,
            "properties": {
                "coupons": {
                    "type": "array", "maxItems": COUPONS, "items": item, "position": 0
                }
            },
            "required": ["coupons"],
            "additionalProperties": false
        })
    };
    let world = World::with_document_types(vec![
        (COUPON, coupon),
        (REDEMPTION, naming(true)),
        (GLANCE, naming(false)),
    ])
    .await;

    let key = |index: usize| GuestValue::Identifier([index as u8 + 1; 32]);
    for index in 0..COUPONS {
        let tags = (0..16).map(|tag| GuestValue::Text(format!("c{index}t{tag}")));
        let mut properties = vec![
            ("key".to_string(), key(index)),
            ("tags".to_string(), GuestValue::Array(tags.collect())),
        ];
        properties
            .extend((0..LISTS).map(|list| (format!("part{list}"), GuestValue::U64(index as u64))));
        let made = world
            .call(ContractMethodCall {
                max_fee: 20_000_000_000,
                ..run(&[create(COUPON, properties)])
            })
            .await;
        assert_success(&made.result);
    }
    let name_all = |document_type: &str| {
        let keys = (0..COUPONS).map(key).collect();
        create(
            document_type,
            vec![("coupons".to_string(), GuestValue::Array(keys))],
        )
    };

    world
        .assert_leaves_room(&name_all(REDEMPTION), &name_all(GLANCE))
        .await;
}

/// Every commitment before the found one has the values of the document hashed once more.
#[tokio::test]
async fn should_not_hash_for_more_competitors_than_the_call_pays_for() {
    const PLEDGE: &str = "pledge";
    const OPENING: &str = "opening";
    /// Holds what an opening does, and answers to no pledge.
    const LETTER: &str = "letter";
    const RIVALS: u64 = 24;
    const PAGES: usize = 7;
    /// Between two texts whose lengths vary, so that they cannot be split in another way.
    const SEPARATOR: &str = "|";

    let pages: Vec<String> = (0..PAGES).map(|page| format!("page{page}")).collect();
    let mut opening_properties = serde_json::Map::new();
    for (position, page) in pages.iter().enumerate() {
        opening_properties.insert(
            page.clone(),
            serde_json::json!({
                "type": "string", "minLength": 1, "maxLength": PAGE_BYTES, "position": position
            }),
        );
    }
    let mut params = vec![];
    for page in &pages {
        if !params.is_empty() {
            params.push(serde_json::json!({ "const": SEPARATOR }));
        }
        params.push(serde_json::json!(page));
    }
    let owned = [vec![serde_json::json!("$ownerId")], params.clone()].concat();
    let letter = serde_json::json!({
        "type": "object",
        "documentsMutable": false,
        "properties": opening_properties.clone(),
        "required": pages.clone(),
        "additionalProperties": false
    });
    let opening = serde_json::json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": false,
        "transferable": 1,
        "properties": opening_properties,
        "required": pages.clone(),
        "creatorRefersTo": {
            "type": "deletableDocument",
            "documentType": PLEDGE,
            "findBy": {
                "$ownerId": "$ownerId",
                "values": { "function": "sys.hash.sha256d", "params": params }
            },
            "constraints": {
                "minimumAgeBlocks": 1,
                "chooseFirst": {
                    "among": "values",
                    "validWhen": {
                        "ownValues": { "function": "sys.hash.sha256d", "params": owned }
                    },
                    "by": ["$createdAtBlockHeight"]
                }
            }
        },
        "additionalProperties": false
    });
    let pledge = serde_json::json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": true,
        "ttl": 3600,
        "properties": { "ownValues": hash(0), "values": hash(1) },
        "indices": [
            {
                "name": "ownerAndOwnValues",
                "properties": [{ "$ownerId": "asc" }, { "ownValues": "asc" }],
                "unique": true
            },
            {
                "name": "ownerAndValues",
                "properties": [{ "$ownerId": "asc" }, { "values": "asc" }],
                "unique": true
            },
            {
                "name": "valuesByHeight",
                "properties": [{ "values": "asc" }, { "$createdAtBlockHeight": "asc" }]
            }
        ],
        "required": ["$createdAt", "$createdAtBlockHeight", "ownValues", "values"],
        "additionalProperties": false
    });
    let mut world =
        World::with_document_types(vec![(PLEDGE, pledge), (OPENING, opening), (LETTER, letter)])
            .await;

    let page = "x".repeat(PAGE_BYTES);
    let all_pages = vec![page.as_str(); PAGES].join(SEPARATOR);
    let values = hash_double(all_pages.as_bytes());
    for rival in 0..RIVALS {
        let rival = rival_of(&mut world.platform, 100 + rival);
        // A valid form of the hash, of nothing.
        let own_values = [7; 32];
        let pledge = world.pledge(&rival, PLEDGE, own_values, values).await;
        world.succeed(vec![pledge]);
    }
    let own_values = hash_double([world.id().as_slice(), all_pages.as_bytes()].concat());
    let ours = create(
        PLEDGE,
        vec![
            (
                "ownValues".to_string(),
                GuestValue::Bytes(own_values.to_vec()),
            ),
            ("values".to_string(), GuestValue::Bytes(values.to_vec())),
        ],
    );
    assert_success(&world.call(run(&[ours])).await.result);
    world.block(vec![]);
    world.block(vec![]);

    let write = |document_type: &str| {
        let pages = pages
            .iter()
            .map(|name| (name.clone(), GuestValue::Text(page.clone())));
        create(document_type, pages.collect())
    };
    world
        .assert_leaves_room(&write(OPENING), &write(LETTER))
        .await;
}

fn rival_of(platform: &mut TempPlatform<Rpc>, seed: u64) -> Actor {
    let rival = Actor::new(platform, seed);
    platform
        .drive
        .add_to_system_credits(rival.identity.balance(), None, PlatformVersion::latest())
        .expect("expected to count the credits of a rival");
    rival
}

impl World {
    async fn pledge(
        &self,
        actor: &Actor,
        document_type: &str,
        own_values: [u8; 32],
        values: [u8; 32],
    ) -> StateTransition {
        let platform_version = PlatformVersion::latest();
        let document_type = self
            .contract
            .document_type_for_name(document_type)
            .expect("expected the document type");
        let nonce = actor.contract_nonce();
        let entropy = [nonce as u8; 32];
        let mut document = Document::V0(DocumentV0 {
            owner_id: actor.id(),
            properties: [
                ("ownValues".to_string(), Value::Bytes32(own_values)),
                ("values".to_string(), Value::Bytes32(values)),
            ]
            .into(),
            revision: Some(1),
            ..Default::default()
        });
        document
            .set_id_for_creation(document_type, &entropy, nonce, platform_version)
            .expect("expected to set the id of a document");
        BatchTransition::new_document_creation_transition_from_document(
            document,
            document_type,
            entropy,
            &actor.key,
            nonce,
            0,
            None,
            &actor.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to build the creation of a document")
    }
}
