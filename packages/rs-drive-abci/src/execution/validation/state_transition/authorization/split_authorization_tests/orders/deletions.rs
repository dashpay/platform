//! What documents that expire count for the later block that deletes them.

use super::*;
use crate::execution::engine::order_rules::tests::{usual_limit, KEPT_SHARE};
use dpp::data_contract::document_type::methods::DocumentTypeBasicMethods;
use dpp::document::{DocumentV0Getters, DocumentV0Setters};
use dpp::version::OrderCosts;
use drive::drive::document::index_levels::{drawn_levels, own_levels};

fn costs() -> OrderCosts {
    PlatformVersion::latest().consensus.ordering.unwrap().costs
}

/// Notes of ten words, of which `more` may be missing. They have so many index levels, those of an index
/// over windows of time among them if there are more than ten indexes have room for.
fn notes(p: &Platform, levels: usize, expires: bool) -> DataContract {
    let word = |place: usize| json!({ "type": "string", "maxLength": 9, "position": place });
    let words = (0..10).map(|place| (format!("word{place}"), word(place)));
    let mut properties: serde_json::Map<_, _> = words.collect();
    let mut required: Vec<_> = properties.keys().cloned().collect();
    properties.insert("more".to_string(), word(10));
    required.push("$createdAt".to_string());
    // Indexes of ten levels, and the last one with what is left. Each begins with another word.
    let windows = if levels > 100 { levels / 10 } else { 0 };
    let mut indices = Vec::new();
    if windows > 0 {
        let below = (0..9).map(|word| json!({ format!("word{word}"): "asc" }));
        let time = [json!({ "$createdAt": "asc" })].into_iter();
        indices.push(json!({
            "name": "windows", "properties": time.chain(below).collect::<Vec<_>>(),
            "timeRange": { "on": "$createdAt", "range": 100 * windows, "step": 100 },
        }));
    }
    let left = levels - 10 * windows;
    for (number, first) in (0..left).step_by(10).enumerate() {
        let words = (number..number + 10.min(left - first)).map(|word| word % 10);
        let words = words.map(|word| json!({ format!("word{word}"): "asc" }));
        let properties = words.collect::<Vec<_>>();
        indices.push(json!({ "name": format!("index{number}"), "properties": properties }));
    }
    let mut note = json!({
        "type": "object", "documentsMutable": true, "canBeDeleted": true,
        "properties": properties, "required": required, "indices": indices,
        "additionalProperties": false,
    });
    if expires {
        note["ttl"] = 3_600.into();
    }
    let content = json!({
        "$formatVersion": "1",
        "id": Identifier::from([1 + levels as u8; 32]),
        "ownerId": Identifier::from([1; 32]),
        "version": 1,
        "documentSchemas": { "note": note },
    });
    insert(p, content)
}

fn insert(p: &Platform, content: serde_json::Value) -> DataContract {
    let contract = DataContract::from_json(content, true, VERSION).unwrap();
    p.drive
        .insert_contract(&contract, BlockInfo::default(), true, None, VERSION)
        .unwrap();
    contract
}

/// A note with these values besides its words.
fn note(contract: &DataContract, who: &Sender, others: &[(&str, &str)]) -> Document {
    let text = |text: &str| Value::Text(text.to_string());
    let words = (0..10).map(|word| (format!("word{word}"), text("a")));
    let others = others.iter();
    let others = others.map(|(name, value)| (name.to_string(), text(value)));
    let mut document: Document = DocumentV0 {
        owner_id: who.identity.id(),
        properties: words.chain(others).collect(),
        revision: Some(1),
        ..Default::default()
    }
    .into();
    let document_type = contract.document_type_for_name("note").unwrap();
    document
        .set_id_for_creation(document_type, &[1; 32], 1, VERSION)
        .unwrap();
    document
}

async fn creation(contract: &DataContract, who: &Sender, document: Document) -> Vec<u8> {
    let create = BatchTransition::new_document_creation_transition_from_document(
        document,
        contract.document_type_for_name("note").unwrap(),
        [1; 32],
        &who.critical_key,
        1,
        0,
        None,
        &who.signer,
        VERSION,
        None,
    );
    create.await.unwrap().serialize_to_bytes().unwrap()
}

/// Whoever may not be able to pay for sure has a place that each order keeps free, for what takes little
/// time. Others of these wait until an order has room for them, and one that takes long is refused until
/// its sender can pay. What later blocks take to delete a document counts for that.
#[tokio::test]
async fn should_look_at_the_deletion_of_a_document_whose_sender_might_not_pay() {
    let limits = [cost_limit() / KEPT_SHARE, usual_limit(&costs())];
    // Ten levels take longer than what an item counts anyway, so the rest is what the words count.
    let words = {
        let mut p = platform();
        let who = sender(&mut p, 45, dash_to_credits!(5.0));
        let ten = notes(&p, 10, false);
        let one = creation(&ten, &who, note(&ten, &who, &[])).await;
        let levels = costs().transition + costs().kilobyte + 10 * costs().index_level_written;
        run_cost(&p, &one).in_its_own_block() - u64::from(levels)
    };
    let mut borders = Vec::new();
    for (expires, limit) in [true, false]
        .into_iter()
        .flat_map(|expires| limits.map(|limit| (expires, limit)))
    {
        let costs = costs();
        let written = |levels: u64| {
            let levels = levels * u64::from(costs.index_level_written);
            let item = (levels + words).max(costs.batch_member.into());
            u64::from(costs.transition + costs.kilobyte) + item
        };
        let deleted = |levels: u64| match expires {
            true => (1 + levels) * u64::from(costs.expiring_weight),
            false => 0,
        };
        let fit = |levels: &u64| written(*levels) + deleted(*levels) <= limit;
        let last = (1..).take_while(fit).last().unwrap();
        borders.push(last);
        for levels in [last, last + 1] {
            let mut p = platform();
            let contract = notes(&p, levels as usize, expires);
            let rich = sender(&mut p, 45, dash_to_credits!(5.0));
            let paid = creation(&contract, &rich, note(&contract, &rich, &[])).await;
            let own = run_cost(&p, &paid);
            assert_eq!(own.later, deleted(levels));
            assert_eq!(own.with_later_blocks() <= limit, levels == last, "{own:?}");

            // This one has just what is asked for.
            let needs = asked(&p, &paid);
            let poor = sender(&mut p, 60, needs);
            let one = creation(&contract, &poor, note(&contract, &poor, &[])).await;
            let found = check_transaction(&p, &one, false);
            if !own.is_long(&costs) {
                assert_eq!(found, (0, i64::MIN), "{levels}");
                let has_place = p.party(&one, &[]).unwrap().may_have_place;
                assert_eq!(has_place, own.with_later_blocks() <= limits[0], "{levels}");
                continue;
            }
            // The error tells who has too little, how much that is and what it takes. With that the same
            // transition is accepted.
            let (id, takes) = (poor.identity.id(), cost(&p, &paid));
            let said = IdentityInsufficientBalanceError::new(id, needs, takes);
            let said = ConsensusError::from(said);
            let info = said.response_info_with_item_index(None, VERSION).unwrap();
            assert_eq!(refusal(&p, &one), (said.code(), info));
            let more = takes - needs;
            p.drive
                .add_to_identity_balance(
                    id.to_buffer(),
                    more,
                    &BlockInfo::default(),
                    true,
                    None,
                    VERSION,
                )
                .unwrap();
            assert_eq!(check_transaction(&p, &one, false), (0, FOR_FEW_ORDERS));
        }
    }
    assert_eq!(borders, [1, 95, 5, 172]);
}

/// Whatever changes a document counts at least what the document then weighs when it is deleted, however
/// often that is, or leaves it with the values that it had.
#[tokio::test]
async fn should_count_what_a_changed_document_weighs_when_it_goes() {
    let mut p = platform();
    let who = sender(&mut p, 45, dash_to_credits!(5.0));
    let mut content = serde_json::to_value(json!({
        "$formatVersion": "1",
        "id": Identifier::from([9; 32]),
        "ownerId": Identifier::from([9; 32]),
        "version": 1,
    }))
    .unwrap();
    let words = (0..10).map(|place| format!("word{place}"));
    let words: Vec<_> = words.chain(["more".to_string()]).collect();
    let word = |place: usize| json!({ "type": "string", "maxLength": 9, "position": place });
    let properties = words.iter().enumerate();
    let properties = properties.map(|(place, name)| (name.clone(), word(place)));
    content["documentSchemas"] = json!({ "note": {
        "type": "object", "documentsMutable": true, "canBeDeleted": true, "ttl": 3_600,
        "transferable": 1, "tradeMode": 1,
        "properties": properties.collect::<serde_json::Map<_, _>>(),
        "required": ["$createdAt", "word0"],
        "indices": [
            { "name": "always", "properties": [{ "word0": "asc" }] },
            { "name": "sometimes", "skipIfAbsent": ["more"],
              "properties": [{ "more": "asc" }, { "word1": "asc" }, { "word2": "asc" }] },
        ],
        "additionalProperties": false,
    } });
    let contract = insert(&p, content);
    let document_type = contract.document_type_for_name("note").unwrap();
    let weight = |document: &Document| 1 + own_levels(document_type, Some(document.properties()));
    let counted = |bytes: &[u8]| run_cost(&p, bytes).later / u64::from(costs().expiring_weight);

    let first = note(&contract, &who, &[]);
    assert_eq!(weight(&first), 2);
    let create = creation(&contract, &who, first.clone()).await;
    assert_eq!(counted(&create), 2);

    let (key, signer) = (&who.critical_key, &who.signer);
    let mut last = first;
    for revision in 2..12 {
        // An index gets the document and loses it again.
        let with: &[(&str, &str)] = match revision % 2 {
            0 => &[("more", "b")],
            _ => &[],
        };
        last = note(&contract, &who, with);
        last.set_revision(Some(revision));
        let replace = BatchTransition::new_document_replacement_transition_from_document(
            last.clone(),
            document_type,
            key,
            revision,
            0,
            None,
            signer,
            VERSION,
            None,
        );
        let replace = replace.await.unwrap().serialize_to_bytes().unwrap();
        let expected = if with.is_empty() { 2 } else { 5 };
        assert_eq!((weight(&last), counted(&replace)), (expected, expected));
    }

    // These change no value that an index has, so it weighs what was counted for the last change.
    let to = Identifier::from([7; 32]);
    let transfer = BatchTransition::new_document_transfer_transition_from_document(
        last.clone(),
        document_type,
        to,
        key,
        13,
        0,
        None,
        signer,
        VERSION,
        None,
    );
    let price = BatchTransition::new_document_update_price_transition_from_document(
        last.clone(),
        document_type,
        5,
        key,
        14,
        0,
        None,
        signer,
        VERSION,
        None,
    );
    let purchase = BatchTransition::new_document_purchase_transition_from_document(
        last.clone(),
        document_type,
        to,
        5,
        key,
        15,
        0,
        None,
        signer,
        VERSION,
        None,
    );
    for transition in [transfer.await, price.await, purchase.await] {
        let bytes = transition.unwrap().serialize_to_bytes().unwrap();
        assert_eq!(counted(&bytes), 0);
    }
    let before = weight(&last);
    last.set_owner_id(to);
    last.set("$price", Value::U64(5));
    assert_eq!(weight(&last), before);
}

/// An index with a drawn value gets the document only from the draw. Each of its levels counts more for the
/// deletion, those before the drawn value too, and as often as the type says, whatever is drawn later.
#[tokio::test]
async fn should_count_more_for_the_deletion_of_what_only_a_draw_writes() {
    let mut p = platform();
    let who = sender(&mut p, 45, dash_to_credits!(5.0));
    let word = |place: usize| json!({ "type": "string", "maxLength": 9, "position": place });
    let words = (0..10).map(|place| (format!("word{place}"), word(place)));
    let mut properties: serde_json::Map<_, _> = words.collect();
    properties.insert("more".to_string(), word(10));
    properties.insert(
        "drawn".to_string(),
        json!({
            "type": "u8", "minimum": 1, "maximum": 100, "position": 11,
            "generatedFrom": { "function": "sys.random.uniform", "params": [] },
        }),
    );
    let window = json!({ "on": "$createdAt", "range": 300, "step": 100 });
    let contract = insert(
        &p,
        json!({
            "$formatVersion": "1",
            "id": Identifier::from([9; 32]),
            "ownerId": Identifier::from([9; 32]),
            "version": 1,
            "documentSchemas": { "note": {
                "type": "object", "documentsMutable": true, "canBeDeleted": true, "ttl": 3_600,
                "properties": properties,
                "required": ["$createdAt", "word0", "word1"],
                "indices": [
                    { "name": "always", "properties": [{ "word0": "asc" }, { "word1": "asc" }] },
                    { "name": "drawn", "skipIfAbsent": ["drawn"], "timeRange": window, "properties":
                        [{ "$createdAt": "asc" }, { "word0": "asc" }, { "drawn": "asc" }] },
                ],
                "additionalProperties": false,
            } },
        }),
    );
    let document_type = contract.document_type_for_name("note").unwrap();
    assert!(document_type.random_draw_work() > 0);
    let costs = costs();
    let count = |levels: u64, drawn: u64| {
        (1 + levels) * u64::from(costs.expiring_weight)
            + drawn * u64::from(costs.expiring_drawn_level)
    };
    // Three windows of three levels, whether the other value is there or not.
    let (levels, drawn) = (11, 9);
    for others in [&[][..], &[("more", "b")][..]] {
        let mut document = note(&contract, &who, others);
        let data = document.properties().clone();
        assert_eq!(own_levels(document_type, Some(&data)), levels);
        assert_eq!(drawn_levels(document_type, Some(&data)), drawn);
        let create = creation(&contract, &who, document.clone()).await;
        assert_eq!(run_cost(&p, &create).later, count(levels, drawn));

        document.set_revision(Some(2));
        let replace = BatchTransition::new_document_replacement_transition_from_document(
            document.clone(),
            document_type,
            &who.critical_key,
            2,
            0,
            None,
            &who.signer,
            VERSION,
            None,
        );
        let replace = replace.await.unwrap().serialize_to_bytes().unwrap();
        assert_eq!(run_cost(&p, &replace).later, count(levels, drawn));

        // With the value it weighs what was counted, and without it no more.
        document.set("drawn", Value::U8(5));
        assert_eq!(
            own_levels(document_type, Some(document.properties())),
            levels
        );
    }
}
