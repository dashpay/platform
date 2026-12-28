//! Orders with batches of several items, of which all are done or none.

use super::*;
use dpp::consensus::basic::state_transition::StateTransitionMaxExpiringTreesExceededError;
use dpp::document::DocumentV0Getters;
use dpp::ProtocolError;
use drive::drive::RootTree;

/// An index over 24 windows with nine properties below creates 504 trees and entries.
fn wide(p: &Platform, indexes: u32, expires: bool) -> DataContract {
    let index = |place: u32| {
        let below = (0..9).map(|word| json!({ format!("word{word}"): "asc" }));
        let properties = [json!({ "$createdAt": "asc" })].into_iter().chain(below);
        let mut window = json!({ "on": "$createdAt", "range": 2_400, "step": 100, "phase": place });
        if expires {
            window["ttl"] = 2_400.into();
        }
        json!({
            "name": format!("index{place}"),
            "properties": properties.collect::<Vec<_>>(),
            "timeRange": window,
        })
    };
    let word = |place: u32| {
        let kind = json!({ "type": "string", "maxLength": 9, "position": place });
        (format!("word{place}"), kind)
    };
    let words = (0..9).map(|word| format!("word{word}"));
    let mut content = json!({
        "$formatVersion": "1",
        "id": Identifier::from([1; 32]),
        "ownerId": Identifier::from([1; 32]),
        "version": 1,
        "documentSchemas": { "note": {
            "type": "object",
            "properties": (0..9).map(word).collect::<serde_json::Map<_, _>>(),
            "required": words.chain(["$createdAt".to_string()]).collect::<Vec<_>>(),
            "additionalProperties": false,
        } },
    });
    if indexes > 0 {
        let indices: Vec<_> = (0..indexes).map(index).collect();
        content["documentSchemas"]["note"]["indices"] = indices.into();
    }
    let version = PlatformVersion::latest();
    let contract = DataContract::from_json(content, true, version).unwrap();
    p.drive
        .insert_contract(&contract, BlockInfo::default(), true, None, version)
        .unwrap();
    contract
}

/// The items of a transition.
fn items_of(transition: Result<StateTransition, ProtocolError>) -> Vec<BatchedTransition> {
    let StateTransition::Batch(batch) = transition.unwrap() else {
        panic!("a batch");
    };
    let items = batch.transitions_iter();
    items.map(|item| item.to_owned_transition()).collect()
}

/// One of these, with an identifier of its own.
fn wide_note(contract: &DataContract, who: &Sender, number: u8) -> Document {
    let document_type = contract.document_type_for_name("note").unwrap();
    let word = |word: u8| {
        let text = Value::Text(format!("{number}-{word}"));
        (format!("word{word}"), text)
    };
    let mut document: Document = DocumentV0 {
        owner_id: who.identity.id(),
        properties: (0..9).map(word).collect(),
        revision: Some(1),
        ..Default::default()
    }
    .into();
    document
        .set_id_for_creation(
            document_type,
            &[number; 32],
            number.into(),
            PlatformVersion::latest(),
        )
        .unwrap();
    document
}

/// The item that creates it, with the same number as its nonce.
async fn creation(contract: &DataContract, who: &Sender, number: u8) -> Vec<BatchedTransition> {
    let create = BatchTransition::new_document_creation_transition_from_document(
        wide_note(contract, who, number),
        contract.document_type_for_name("note").unwrap(),
        [number; 32],
        &who.critical_key,
        number.into(),
        0,
        None,
        &who.signer,
        PlatformVersion::latest(),
        None,
    );
    items_of(create.await)
}

async fn signed(who: &Sender, items: Vec<BatchedTransition>) -> Vec<u8> {
    let batch = BatchTransitionV1 {
        owner_id: who.identity.id(),
        transitions: items,
        ..Default::default()
    };
    let mut batch = StateTransition::from(BatchTransition::V1(batch));
    let level: Option<fn(_, _) -> _> = Some(|_, _| Ok(SecurityLevel::HIGH));
    batch
        .sign_external(&who.critical_key, &who.signer, level)
        .await
        .unwrap();
    batch.serialize_to_bytes().unwrap()
}

/// The creation of so many of these at once.
async fn wide_notes(contract: &DataContract, who: &Sender, count: u8) -> Vec<u8> {
    let mut items = Vec::new();
    for number in 1..=count {
        items.extend(creation(contract, who, number).await);
    }
    signed(who, items).await
}

/// What a batch creates counts together, and more than the largest document could create is refused, or
/// the windows would expire faster than blocks remove them.
#[tokio::test]
async fn should_refuse_what_creates_more_trees_than_the_largest_document() {
    let mut p = platform();
    ready(&mut p, PlatformVersion::latest());
    let contract = wide(&p, 5, true);
    let who = sender(&mut p, 45, dash_to_credits!(50.0));
    let (two, three) = (
        wide_notes(&contract, &who, 2).await,
        wide_notes(&contract, &who, 3).await,
    );
    let limits = &PlatformVersion::latest().system_limits;
    let most = u64::from(limits.max_expiring_trees_per_transition.unwrap());
    let own = run_cost(&p, &three);
    assert_eq!((run_cost(&p, &two).trees, own.trees), (5_040, 7_560));
    let costs = PlatformVersion::latest().consensus.ordering.unwrap().costs;
    assert!(!own.is_too_long(&costs), "{own:?}");
    assert_eq!(check_transaction(&p, &two, false), (0, FOR_FEW_ORDERS));
    let said = StateTransitionMaxExpiringTreesExceededError::new(own.trees, most);
    let said = ConsensusError::from(said);
    let info = said.response_info_with_item_index(None, PlatformVersion::latest());
    assert_eq!(refusal(&p, &three), (said.code(), info.unwrap()));

    // Nobody orders it, and a block leaves it out, whoever did. Nobody is to blame.
    let turn = next_long_turn(&p);
    let waiting = [&three[..], &two[..]];
    let chosen = choose_for(&p, turn, ENDLESS, &waiting, EarlierOrders::default());
    assert_eq!(chosen, [1]);
    let ordered = [three, two];
    let order = order_of(&mut p, &ordered);
    let order = in_turn(&p, order);
    let app = ConsensusAbciApplication::new(&p.platform);
    let built = complete(&app, &order, &NOTHING, &go_on).unwrap();
    assert_eq!(kept(&built), [1]);
    assert_eq!(crowded_out(&p, &ordered, &[1]), [0]);
}

/// A block that left one out without a reason counts against it, as with all others.
#[tokio::test]
async fn should_not_order_a_batch_again_that_blocks_left_out_too_often() {
    let mut p = platform_with_lock();
    let contract = wide(&p, 0, false);
    let who = sender(&mut p, 45, dash_to_credits!(5.0));
    for count in 1..=2 {
        let waiting = [wide_notes(&contract, &who, count).await];
        assert_eq!(check_transaction(&p, &waiting[0], false), (0, 0));
        let mut left_out = Vec::new();
        for expected in [true, true, false] {
            assert_eq!(picks(&p, &waiting, &[], &left_out), [expected], "{count}");
            left_out.push(waiting[0].clone());
        }
    }
}

/// Posts with these names in one batch.
async fn posts(contract: &DataContract, who: &Sender, names: &[String]) -> Vec<u8> {
    let version = PlatformVersion::latest();
    let document_type = contract.document_type_for_name("post").unwrap();
    let mut items = Vec::new();
    for (place, name) in names.iter().enumerate() {
        let number = place as u8 + 1;
        let mut document: Document = DocumentV0 {
            owner_id: who.identity.id(),
            properties: BTreeMap::from([("name".to_string(), Value::Text(name.clone()))]),
            ..Default::default()
        }
        .into();
        let entropy = [number; 32];
        document
            .set_id_for_creation(document_type, &entropy, number.into(), version)
            .unwrap();
        let create = BatchTransition::new_document_creation_transition_from_document(
            document,
            document_type,
            entropy,
            &who.critical_key,
            number.into(),
            0,
            None,
            &who.signer,
            version,
            None,
        );
        items.extend(items_of(create.await));
    }
    signed(who, items).await
}

/// So many batches of two posts with the same name. The second one always fails, which only the block
/// finds.
async fn failing_batches(p: &mut Platform, contract: &DataContract, count: u64) -> Vec<Vec<u8>> {
    let mut all = Vec::new();
    for seed in 0..count {
        let who = sender(p, 45 + 15 * seed, dash_to_credits!(5.0));
        let batch = posts(contract, &who, &[format!("x{seed}"), format!("x{seed}")]).await;
        assert_eq!(check_transaction(p, &batch, false), (0, 0));
        all.push(batch);
    }
    all
}

/// After seven it had to undo a block runs no more batches of several items. Whoever sent those, or the
/// ones that were undone without a fee, is not to blame, and all of them go again.
#[tokio::test]
async fn should_blame_nobody_for_a_batch_after_those_a_block_had_to_undo() {
    let mut p = platform_with_lock();
    let contract = forum(&p);
    let mut all = failing_batches(&mut p, &contract, 7).await;
    for seed in 0..3 {
        let who = sender(&mut p, 300 + 15 * seed, dash_to_credits!(5.0));
        let names = [format!("a{seed}"), format!("b{seed}")];
        all.push(posts(&contract, &who, &names).await);
    }
    let order = order_of(&mut p, &all);
    let app = ConsensusAbciApplication::new(&p.platform);
    let built = complete(&app, &order, &NOTHING, &go_on).unwrap();
    assert_eq!(kept(&built), [0, 1, 2, 3]);
    let mut results: Vec<_> = built.tx_results.iter().map(|one| Some(one.code)).collect();
    assert!(results.iter().all(|code| *code != Some(0)));
    results.resize(all.len(), None);
    assert_eq!(crowded_out_after(&p, 2, &all, &results), [4, 5, 6, 7, 8, 9]);

    // Fewer that failed are no reason, nor are those that come after it, or run.
    let mut fewer = results.clone();
    fewer[0] = Some(0);
    assert_eq!(crowded_out_after(&p, 2, &all, &fewer), [] as [usize; 0]);
    let mut turned = all.clone();
    turned.rotate_left(4);
    results.rotate_left(4);
    assert_eq!(
        crowded_out_after(&p, 2, &turned, &results),
        [] as [usize; 0]
    );
    // The next one of the same owner does not run either.
    let twice = [all[0].clone(), all[0].clone(), all[7].clone()];
    let results = [Some(1), None, None];
    assert_eq!(crowded_out_after(&p, 2, &twice, &results), [1]);
}

/// Batches that fail cost the others no more than a part of the order.
#[tokio::test]
async fn should_give_batches_of_several_items_a_part_of_an_order_while_others_wait() {
    let mut p = platform_with_lock();
    let contract = forum(&p);
    let mut batches = failing_batches(&mut p, &contract, 7).await;
    for seed in 0..2 {
        let who = sender(&mut p, 300 + 15 * seed, dash_to_credits!(5.0));
        let names: Vec<_> = (0..10).map(|one| format!("t{seed}{one}")).collect();
        batches.push(posts(&contract, &who, &names).await);
    }
    let to = sender(&mut p, 900, dash_to_credits!(1.0)).identity.id();
    let mut payments = Vec::new();
    for seed in 0..100 {
        let who = sender(&mut p, 1_000 + 15 * seed, dash_to_credits!(5.0));
        payments.push(payment(&who, to, 1_000_000, 1).await.transaction);
    }
    let count = |picks: &[bool]| picks.iter().filter(|one| **one).count();
    let alone = count(&picks(&p, &payments, &[], &[]));
    let all = [batches.clone(), payments].concat();
    let picked = picks(&p, &all, &[], &[]);
    let (of_batches, of_payments) = picked.split_at(batches.len());
    let taken = batches.iter().zip(of_batches).filter(|(_, one)| **one);
    let taken: u64 = taken.map(|(one, _)| run_cost(&p, one).total()).sum();
    assert!(taken <= cost_limit() / 3, "{taken}");
    let left = count(of_payments);
    assert!(left < alone && left >= alone * 3 / 5, "{left} of {alone}");
    // With nobody else they get the rest.
    assert!(count(&picks(&p, &batches, &[], &[])) > count(of_batches));
}

/// A batch of several items has a bill like all others, so whoever can surely pay for it does not wait
/// behind those who might not.
#[tokio::test]
async fn should_know_who_pays_for_a_batch_of_several_items() {
    let mut p = platform();
    let contract = wide(&p, 0, false);
    let rich = sender(&mut p, 45, dash_to_credits!(5.0));
    let batch = wide_notes(&contract, &rich, 3).await;
    let (least, enough) = (asked(&p, &batch), cost(&p, &batch));
    // Each item adds to it.
    let fewer = wide_notes(&contract, &rich, 2).await;
    assert!(asked(&p, &fewer) < least && cost(&p, &fewer) < enough);
    let doubtful = (0, i64::MIN);
    let cases = [(enough, (0, 0)), (enough - 1, doubtful), (least, doubtful)];
    for (seed, (balance, expected)) in cases.into_iter().enumerate() {
        let who = sender(&mut p, 60 + 15 * seed as u64, balance);
        let batch = wide_notes(&contract, &who, 3).await;
        assert_eq!(check_transaction(&p, &batch, false), expected, "{balance}");
        assert_eq!(check_transaction(&p, &batch, true), expected, "{balance}");
    }
    let poor = sender(&mut p, 150, least - 1);
    let batch = wide_notes(&contract, &poor, 3).await;
    assert_ne!(check_transaction(&p, &batch, false).0, 0);
}

/// No item takes too long by itself, and all together do.
#[tokio::test]
async fn should_refuse_a_batch_that_takes_too_long_only_by_the_sum() {
    let mut p = platform();
    ready(&mut p, PlatformVersion::latest());
    let contract = wide(&p, 5, false);
    let who = sender(&mut p, 45, dash_to_credits!(100.0));
    let costs = PlatformVersion::latest().consensus.ordering.unwrap().costs;
    let (one, ten) = (
        wide_notes(&contract, &who, 1).await,
        wide_notes(&contract, &who, 10).await,
    );
    let (own, all) = (run_cost(&p, &one), run_cost(&p, &ten));
    assert_eq!((own.trees, all.trees), (0, 0));
    assert!(own.total() < u64::from(costs.longest) / 8, "{own:?}");
    assert!(all.is_too_long(&costs), "{all:?}");
    assert_eq!(check_transaction(&p, &one, false), (0, FOR_FEW_ORDERS));
    let said = StateTransitionTakesTooLongError::new(all.total(), costs.longest.into());
    let said = ConsensusError::from(said);
    let info = said.response_info_with_item_index(None, PlatformVersion::latest());
    assert_eq!(refusal(&p, &ten), (said.code(), info.unwrap()));

    let ordered = [ten, one];
    let order = order_of(&mut p, &ordered);
    let order = in_turn(&p, order);
    let app = ConsensusAbciApplication::new(&p.platform);
    let built = complete(&app, &order, &NOTHING, &go_on).unwrap();
    assert_eq!(kept(&built), [1]);
    assert_eq!(crowded_out(&p, &ordered, &[1]), [0]);
}

/// The results of a block with these, how many of so many documents are there after it, and what is
/// left of a balance.
fn after_a_block(
    p: &Platform,
    contract: &DataContract,
    who: &Sender,
    all: &[Vec<u8>],
    documents: &[(&str, Identifier)],
) -> (Vec<StateTransitionExecutionResult>, usize, Credits) {
    let version = PlatformVersion::latest();
    let state = p.state.load();
    let transaction = p.drive.grove.start_transaction();
    let block = BlockInfo {
        time_ms: 1_006_000,
        height: 3,
        ..Default::default()
    };
    let ran = p
        .process_raw_state_transitions(all, &state, &block, &transaction, version, true, None)
        .unwrap();
    let is_there = |(name, id): &&(&str, Identifier)| {
        let path = [
            &[RootTree::DataContractDocuments as u8][..],
            contract.id_ref().as_bytes(),
            &[1],
            name.as_bytes(),
            &[0],
        ];
        let found = p.drive.grove.has_raw(
            path.as_slice(),
            id.as_slice(),
            Some(&transaction),
            &version.drive.grove_version,
        );
        found.unwrap().unwrap()
    };
    let count = documents.iter().filter(is_there).count();
    let id = who.identity.id().to_buffer();
    let balance = p
        .drive
        .fetch_identity_balance(id, Some(&transaction), version);
    (
        ran.into_execution_results(),
        count,
        balance.unwrap().unwrap(),
    )
}

/// With the last of ten items its sender has too little. `check_tx` tells what all of them take, and if
/// somebody orders it all the same, nothing of it is left but the bill.
#[tokio::test]
async fn should_ask_for_all_ten_items_of_whoever_can_pay_for_nine() {
    let mut p = platform_with_lock();
    let contract = wide(&p, 0, false);
    let rich = sender(&mut p, 45, dash_to_credits!(5.0));
    let nine = asked(&p, &wide_notes(&contract, &rich, 9).await);
    let ten = asked(&p, &wide_notes(&contract, &rich, 10).await);
    assert!(nine < ten);
    let poor = sender(&mut p, 60, nine);
    let nine_items = wide_notes(&contract, &poor, 9).await;
    let ten_items = wide_notes(&contract, &poor, 10).await;
    assert_eq!(check_transaction(&p, &nine_items, false).0, 0);
    let said = IdentityInsufficientBalanceError::new(poor.identity.id(), nine, ten);
    assert_eq!(
        check_transaction(&p, &ten_items, false).0,
        ConsensusError::from(said).code()
    );

    let ids: Vec<_> = (1..=10)
        .map(|number| ("note", wide_note(&contract, &poor, number).id()))
        .collect();
    let (results, notes, _) = after_a_block(&p, &contract, &poor, &[nine_items], &ids);
    assert_matches!(
        results.as_slice(),
        [StateTransitionExecutionResult::SuccessfulExecution { .. }]
    );
    assert_eq!(notes, 9);
    // A block takes less than `check_tx` asks for, so somebody who lacks a little may get all ten.
    let (results, notes, _) = after_a_block(&p, &contract, &poor, &[ten_items], &ids);
    assert_matches!(
        results.as_slice(),
        [StateTransitionExecutionResult::SuccessfulExecution { .. }]
    );
    assert_eq!(notes, 10);
    // With less than that one item finds too little, and the sender pays for the refusal.
    let mut refused = 0;
    for tenths in 1..10 {
        let balance = nine * tenths / 10;
        let poor = sender(&mut p, 75 + 15 * tenths, balance);
        let items = wide_notes(&contract, &poor, 10).await;
        assert_ne!(check_transaction(&p, &items, false).0, 0);
        let ids: Vec<_> = (1..=10)
            .map(|number| ("note", wide_note(&contract, &poor, number).id()))
            .collect();
        let (results, notes, left) = after_a_block(&p, &contract, &poor, &[items], &ids);
        match results.as_slice() {
            [StateTransitionExecutionResult::SuccessfulExecution { .. }] => assert_eq!(notes, 10),
            [StateTransitionExecutionResult::PaidConsensusError { .. }] => {
                assert_eq!(notes, 0);
                assert!(left < balance);
                refused += 1;
            }
            [StateTransitionExecutionResult::UnpaidConsensusError(_)] => {
                assert_eq!((notes, left), (0, balance))
            }
            other => panic!("{other:?}"),
        }
    }
    assert!(refused > 0);
}

/// Posts, of which each name is there once, and replies to them.
fn forum(p: &Platform) -> DataContract {
    let to_post = json!({
        "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32, "position": 0,
        "contentMediaType": "application/x.dash.dpp.identifier",
        "refersTo": { "type": "permanentDocument", "documentType": "post" },
    });
    let content = json!({
        "$formatVersion": "1",
        "id": Identifier::from([1; 32]),
        "ownerId": Identifier::from([1; 32]),
        "version": 1,
        "documentSchemas": {
            "post": {
                "type": "object", "documentsMutable": false, "canBeDeleted": false,
                "properties": { "name": { "type": "string", "maxLength": 9, "position": 0 } },
                "indices": [
                    { "name": "byName", "properties": [{ "name": "asc" }], "unique": true },
                ],
                "required": ["name"],
                "additionalProperties": false,
            },
            "reply": {
                "type": "object", "documentsMutable": false, "canBeDeleted": false,
                "properties": { "to": to_post },
                "required": ["to"],
                "additionalProperties": false,
            },
        },
    });
    let version = PlatformVersion::latest();
    let contract = DataContract::from_json(content, true, version).unwrap();
    p.drive
        .insert_contract(&contract, BlockInfo::default(), true, None, version)
        .unwrap();
    contract
}

/// `check_tx` judges each item by the last state, and a block after those before it.
#[tokio::test]
async fn should_judge_items_that_depend_on_each_other_by_the_last_state() {
    let mut p = platform();
    let contract = forum(&p);
    let who = sender(&mut p, 45, dash_to_credits!(5.0));
    let version = PlatformVersion::latest();
    let item = async |name: &str, number: u8, property: &str, value: Value| {
        let document_type = contract.document_type_for_name(name).unwrap();
        let mut document: Document = DocumentV0 {
            owner_id: who.identity.id(),
            properties: BTreeMap::from([(property.to_string(), value)]),
            ..Default::default()
        }
        .into();
        let (entropy, nonce) = ([number; 32], number.into());
        document
            .set_id_for_creation(document_type, &entropy, nonce, version)
            .unwrap();
        let id = document.id();
        let create = BatchTransition::new_document_creation_transition_from_document(
            document,
            document_type,
            entropy,
            &who.critical_key,
            nonce,
            0,
            None,
            &who.signer,
            version,
            None,
        );
        (id, items_of(create.await))
    };
    let named = |name: &str| Value::Text(name.to_string());
    let (post, mut items) = item("post", 1, "name", named("a")).await;
    let to_post = Value::Identifier(post.to_buffer());
    let (reply, more) = item("reply", 2, "to", to_post).await;
    items.extend(more);
    let depends = signed(&who, items).await;
    let mut items = item("post", 1, "name", named("a")).await.1;
    let (other, more) = item("post", 2, "name", named("a")).await;
    items.extend(more);
    let ids = [("post", post), ("reply", reply), ("post", other)];
    let conflicts = signed(&who, items).await;
    let balance = dash_to_credits!(5.0);
    // The post is not in the last state. No check looks for it there, and a block finds it.
    assert_eq!(check_transaction(&p, &depends, false).0, 0);
    let (results, count, left) = after_a_block(&p, &contract, &who, &[depends.clone()], &ids);
    assert_matches!(
        results.as_slice(),
        [StateTransitionExecutionResult::SuccessfulExecution { .. }]
    );
    assert_eq!(count, 2);
    assert!(balance - left <= asked(&p, &depends));
    // Each name is free in the last state, and only the first one gets it. So neither is there, and
    // its sender pays no more than was asked for.
    assert_eq!(check_transaction(&p, &conflicts, false).0, 0);
    let (results, count, left) = after_a_block(&p, &contract, &who, &[conflicts.clone()], &ids);
    assert_matches!(
        results.as_slice(),
        [StateTransitionExecutionResult::PaidConsensusError {
            item_index: Some(1),
            ..
        }]
    );
    assert_eq!(count, 0);
    assert!(left < balance && balance - left <= asked(&p, &conflicts));
}
