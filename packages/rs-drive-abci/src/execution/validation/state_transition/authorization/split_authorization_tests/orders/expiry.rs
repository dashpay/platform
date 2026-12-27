//! Orders whose documents drop what has expired of the time ranges of their type.

use super::*;
use crate::execution::engine::order_rules::tests::{drops, pick_at, RunCost};
use crate::execution::engine::order_rules::{OrderDraft, WaitingTransaction};
use crate::test::helpers::setup::TempPlatform;
use dpp::data_contract::document_type::DocumentTypeRef;
use drive::grovedb_storage::rocksdb_storage::RocksDbStorage;

/// The time of the order that `process_at` makes. By then the windows of `OLD` are long over.
const NOW: u64 = 1_006_000;
const OLD: u64 = 500_000;

/// Notes with rankings in windows, memos with a small index in one window each, and orders that
/// consume vouchers, which are in windows too.
fn shop(p: &Platform) -> DataContract {
    let mut content = vouchers_json(0, 1);
    let types = content["documentSchemas"].as_object_mut().unwrap();
    let voucher = types["voucher"].as_object_mut().unwrap();
    let mut required = voucher["required"].as_array().unwrap().clone();
    required.push("$createdAt".into());
    voucher.insert("required".to_string(), required.into());
    let window = json!({ "on": "$createdAt", "range": 3, "step": 1, "ttl": 3 });
    voucher["indices"].as_array_mut().unwrap().push(json!({
        "name": "windowed", "timeRange": window,
        "properties": [{ "$createdAt": "asc" }, { "word0": "asc" }, { "word1": "asc" }],
    }));
    let word = |position: u8| json!({ "type": "string", "maxLength": 32, "position": position });
    types.insert(
        "note".to_string(),
        json!({
            "type": "object", "documentsMutable": true, "canBeDeleted": true,
            "properties": { "tag": word(0), "text": word(1) },
            "indices": [{
                "name": "trending", "timeRange": window, "countable": "countable",
                "rangeCountable": true, "rankedCountable": { "at": ["tag", "text"] },
                "properties": [{ "$createdAt": "asc" }, { "tag": "asc" }, { "text": "asc" }],
            }],
            "required": ["$createdAt", "tag", "text"],
            "additionalProperties": false,
        }),
    );
    let mut memo = types["note"].clone();
    memo["indices"] = json!([{
        "name": "windowed",
        "timeRange": { "on": "$createdAt", "range": 1, "step": 1, "ttl": 3 },
        "properties": [{ "$createdAt": "asc" }, { "tag": "asc" }],
    }]);
    types.insert("memo".to_string(), memo);
    let contract = DataContract::from_json(content, true, VERSION).unwrap();
    p.drive
        .insert_contract(&contract, BlockInfo::default(), true, None, VERSION)
        .unwrap();
    contract
}

/// Writes a document of long ago.
fn add_old(p: &Platform, of: (&DataContract, DocumentTypeRef), document: DocumentV0, time_ms: u64) {
    let document: Document = DocumentV0 {
        created_at: Some(time_ms),
        created_at_block_height: Some(0),
        ..document
    }
    .into();
    let document = DocumentAndContractInfo {
        owned_document_info: OwnedDocumentInfo {
            document_info: DocumentInfo::DocumentRefInfo((&document, None)),
            owner_id: None,
        },
        contract: of.0,
        document_type: of.1,
    };
    let block = BlockInfo::default_with_time(time_ms);
    p.drive
        .add_document_for_contract(document, false, block, true, None, VERSION)
        .unwrap();
}

/// Notes with a value each that no other one has.
fn add_notes(p: &Platform, contract: &DataContract, numbers: Range<u32>, owner: Identifier) {
    add_many(p, contract, "note", numbers, owner)
}

fn add_many(
    p: &Platform,
    contract: &DataContract,
    name: &str,
    numbers: Range<u32>,
    owner: Identifier,
) {
    let word = |word: String| Value::Text(word);
    let note = contract.document_type_for_name(name).unwrap();
    for number in numbers {
        let properties = BTreeMap::from([
            ("tag".to_string(), word(format!("tag{}", number % 7))),
            ("text".to_string(), word(format!("text{number}"))),
        ]);
        let document = DocumentV0 {
            id: hash_single(number.to_be_bytes()).into(),
            owner_id: owner,
            properties,
            revision: Some(1),
            ..Default::default()
        };
        add_old(p, (contract, note), document, OLD + u64::from(number) * 100);
    }
}

/// Six vouchers in the same windows.
fn add_vouchers(p: &Platform, contract: &DataContract, owner: Identifier) {
    let word = |word: String| Value::Text(word);
    let voucher = contract.document_type_for_name("voucher").unwrap();
    for code in 0..6 {
        let words = (0..9).map(|place| (format!("word{place}"), word(format!("{place}-{code}"))));
        let own = [
            ("code".to_string(), Value::Identifier([code; 32])),
            (
                "tags".to_string(),
                Value::Array(vec![word("a".to_string())]),
            ),
        ];
        let document = DocumentV0 {
            id: Identifier::from([100 + code; 32]),
            owner_id: owner,
            properties: words.chain(own).collect(),
            ..Default::default()
        };
        add_old(p, (contract, voucher), document, OLD);
    }
}

async fn note(contract: &DataContract, who: &Sender, tag: &str) -> Vec<u8> {
    written(contract, "note", who, tag).await
}

/// The creation of a document of this type.
async fn written(contract: &DataContract, name: &str, who: &Sender, tag: &str) -> Vec<u8> {
    let document_type = contract.document_type_for_name(name).unwrap();
    let words = [("tag", tag), ("text", "new")];
    let words = words.map(|(name, word)| (name.to_string(), Value::Text(word.to_string())));
    let mut document: Document = DocumentV0 {
        owner_id: who.identity.id(),
        properties: words.into(),
        revision: Some(1),
        ..Default::default()
    }
    .into();
    document
        .set_id_for_creation(document_type, &[3; 32], 1, VERSION)
        .unwrap();
    let create = BatchTransition::new_document_creation_transition_from_document(
        document,
        document_type,
        [3; 32],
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

/// What stands expired is dropped by several documents of a block, some of them written by the same
/// transition.
async fn full_shop() -> (Platform, RequestProcessProposal) {
    let mut p = platform();
    let contract = shop(&p);
    let who = sender(&mut p, 45, dash_to_credits!(5.0));
    add_notes(&p, &contract, 0..60, who.identity.id());
    add_vouchers(&p, &contract, who.identity.id());
    let mut all = vec![order_of_vouchers(&contract, &who, 3).await];
    for seed in 0..3 {
        let who = sender(&mut p, 60 + 15 * seed, dash_to_credits!(5.0));
        all.push(note(&contract, &who, "tag1").await);
    }
    let order = order_of(&mut p, &all);
    (p, order)
}

#[tokio::test]
async fn should_drop_the_same_of_what_has_expired_wherever_a_block_runs() {
    let (p, order) = full_shop().await;
    let all = bytes_of(&order);
    let app = ConsensusAbciApplication::new(&p.platform);
    // It is stopped after some of the drops, and begins again.
    let ends = |place: usize| match place {
        2 => NextTransaction::Stop,
        _ => NextTransaction::Run,
    };
    let stopped = complete(&app, &order, &NOTHING, &ends);
    assert!(stopped.is_err());
    let built = complete(&app, &order, &NOTHING, &go_on).unwrap();
    assert_eq!(kept(&built), [0, 1, 2, 3]);
    assert!(all.iter().all(|one| drops(&p, one, NOW) > 0));

    let accepted = (ProposalStatus::Accept, built.app_hash.clone());
    assert_eq!(check(&app, &order), accepted);
    let serial = app.process_proposal(order.clone()).unwrap();
    assert_eq!((serial.status(), serial.app_hash), accepted);
    // One that has just started, and one that made everything again since genesis.
    let restarted = ConsensusAbciApplication::new(&p.platform);
    assert_eq!(check(&restarted, &order), accepted);
    let (other, same_order) = full_shop().await;
    assert_eq!(bytes_of(&same_order), all);
    let other = ConsensusAbciApplication::new(&other.platform);
    assert_eq!(check(&other, &same_order), accepted);
}

/// Each document drops as much as its type allows, and the block has no room for what takes longer
/// with that.
#[tokio::test]
async fn should_count_what_documents_drop_of_expired_windows() {
    let mut p = platform_with_lock();
    let contract = shop(&p);
    let who = sender(&mut p, 45, dash_to_credits!(5.0));
    let mut notes = Vec::new();
    for seed in 0..40 {
        let who = sender(&mut p, 100 + 15 * seed, dash_to_credits!(5.0));
        let note = note(&contract, &who, "tag").await;
        assert_eq!(check_transaction(&p, &note, false).0, 0);
        notes.push(note);
    }
    let consumes = order_of_vouchers(&contract, &who, 3).await;
    let costs = PlatformVersion::latest().consensus.ordering.unwrap().costs;
    let tree = u64::from(costs.expired_tree);
    let picked = |p: &Platform| {
        let pick = pick_at(p, NOW, 1, &notes, EarlierOrders::default());
        let taken = pick.choices.iter();
        taken.filter(|one| **one == OrderChoice::Taken).count()
    };
    let without = picked(&p);
    assert_eq!(drops(&p, &notes[0], NOW), 0);

    // One note, which stands in three windows that hold a tree for the names, one for the tag, one for
    // the names below, and one for the text with its entries.
    add_notes(&p, &contract, 0..1, who.identity.id());
    assert_eq!(drops(&p, &notes[0], NOW), 3 * 6 * tree);
    assert_eq!(drops(&p, &notes[0], OLD), 0, "nothing has expired");
    let own = run_cost(&p, &notes[0]);

    // Now there is more than one of them may drop: as much as it creates itself, and a little more.
    add_notes(&p, &contract, 1..200, who.identity.id());
    add_vouchers(&p, &contract, who.identity.id());
    assert_eq!(drops(&p, &notes[0], NOW), (3 * 6 + 32) * tree);
    // Six vouchers stand in the same three windows. What consumes three of them creates none.
    assert_eq!(drops(&p, &consumes, NOW), 32 * tree);
    assert_eq!(run_cost(&p, &notes[0]), own, "that makes none long");
    let with = picked(&p);
    assert!(with > 0 && with < without, "{with} of {without}");
    let each = own.total() + (3 * 6 + 32) * tree;
    assert!(
        with as u64 * each <= cost_limit(),
        "the block has room for all"
    );

    // The run of an order leaves out what makes it too long, and the rest fits.
    let order = order_of(&mut p, &notes[..without]);
    let app = ConsensusAbciApplication::new(&p.platform);
    let built = complete(&app, &order, &NOTHING, &go_on).unwrap();
    let places = kept(&built);
    assert!(places.len() < without, "{} of {without}", places.len());
    let accepted = (ProposalStatus::Accept, built.app_hash);
    assert_eq!(check(&app, &only(&order, &places)), accepted);

    // Nobody is to blame for these, whether a node knows what the block dropped or not.
    let left_out: Vec<_> = (0..without)
        .filter(|place| !places.contains(place))
        .collect();
    let all = bytes_of(&order);
    let is_kept: Vec<_> = (0..without).map(|place| places.contains(&place)).collect();
    let ran = |height| RanOrder {
        order: self::order(&all),
        height,
        time_ms: NOW,
        kept: &is_kept,
    };
    let dropped = places.iter().map(|_| 3 * 6 + 32).sum();
    p.dropped_trees.note(3, dropped);
    for height in [3, 4] {
        let crowded = p.crowded_out(ran(height)).unwrap();
        assert!(left_out.iter().all(|place| crowded.contains(place)));
    }
}

/// Whoever does not pay is to blame, however much documents before could have dropped that had not to.
#[tokio::test]
async fn should_blame_who_does_not_pay_behind_documents_in_windows() {
    let mut p = platform();
    let contract = shop(&p);
    let mut all = Vec::new();
    for seed in 0..15 {
        let who = sender(&mut p, 100 + 15 * seed, dash_to_credits!(5.0));
        all.push(note(&contract, &who, "tag").await);
    }
    let to = sender(&mut p, 45, dash_to_credits!(5.0));
    all.push(payment(&to, contract.id(), 1_000_000, 1).await.transaction);
    let kept: Vec<_> = (0..15).collect();
    let costs = PlatformVersion::latest().consensus.ordering.unwrap().costs;
    let own: u64 = all.iter().map(|one| run_cost(&p, one).total()).sum();
    assert!(own < cost_limit(), "there is room for all");
    assert_eq!(crowded_out(&p, &all, &kept), [] as [usize; 0]);
    // Had the block dropped as much as there was room for, there would have been none for the last.
    let left = (cost_limit() - own) / u64::from(costs.expired_tree);
    let kept: Vec<_> = (0..all.len()).map(|place| place < 15).collect();
    for (dropped, crowded) in [(left / 2, vec![]), (left + 5, vec![15])] {
        p.dropped_trees.note(3, dropped);
        let ran = RanOrder {
            order: self::order(&all),
            height: 3,
            time_ms: NOW,
            kept: &kept,
        };
        assert_eq!(p.crowded_out(ran).unwrap(), crowded, "{dropped}");
    }
}

/// Whoever was left out for want of room stays free of blame when the next block has dropped the rest
/// before anybody asks.
#[tokio::test]
async fn should_blame_nobody_when_a_later_block_dropped_the_rest() {
    let mut p = platform();
    let contract = shop(&p);
    let mut notes = Vec::new();
    for seed in 0..12 {
        let who = sender(&mut p, 100 + 15 * seed, dash_to_credits!(5.0));
        notes.push(note(&contract, &who, "tag").await);
    }
    let costs = PlatformVersion::latest().consensus.ordering.unwrap().costs;
    let each = run_cost(&p, &notes[0]).total() + 50 * u64::from(costs.expired_tree);
    let fit = (cost_limit() / each) as usize;
    let kept: Vec<_> = (0..notes.len()).map(|place| place < fit).collect();
    let ran = RanOrder {
        order: self::order(&notes),
        height: 3,
        time_ms: NOW,
        kept: &kept,
    };
    p.dropped_trees.note(3, 50 * fit as u64);
    p.dropped_trees.note(4, 1_000);
    let left_out: Vec<_> = (fit..notes.len()).collect();
    assert_eq!(p.crowded_out(ran).unwrap(), left_out);
}

/// What a long document drops takes no room from others, so nobody can hide behind it.
#[tokio::test]
async fn should_blame_who_does_not_pay_behind_a_long_document_that_dropped_much() {
    let mut p = platform();
    let contract = indexed(&p, 1, 16);
    let writer = sender(&mut p, 45, dash_to_credits!(5.0));
    let to = sender(&mut p, 100, dash_to_credits!(5.0)).identity.id();
    let long = indexed_note(&contract, &writer, 1).await.1;
    let order = [long, payment(&writer, to, 1_000_000, 2).await.transaction];
    p.dropped_trees.note(3, 1_000);
    let ran = RanOrder {
        order: self::order(&order),
        height: 3,
        time_ms: NOW,
        kept: &[true, false],
    };
    assert_eq!(p.crowded_out(ran).unwrap(), [] as [usize; 0]);
}

/// A node learns from the cleanup after a block how much that block dropped.
#[tokio::test]
async fn should_know_how_much_a_block_dropped() {
    let (p, order) = full_shop().await;
    p.drive
        .grove
        .flush_pending_prefix_drops(&VERSION.drive.grove_version)
        .unwrap();
    let app = ConsensusAbciApplication::new(&p.platform);
    let built = complete(&app, &order, &NOTHING, &go_on).unwrap();
    app.adopt_block(&order).unwrap();
    app.extend_vote(RequestExtendVote {
        hash: order.hash.clone(),
        height: order.height,
        round: 0,
    })
    .unwrap();
    app.finalize_block(finalize(&p, &order, built.app_hash))
        .unwrap();
    assert_eq!(p.dropped_trees.of_block(3), Some(32 + 3 * 50));
    assert_eq!(p.dropped_trees.of_block(4), None);
}

/// What nobody might pay for has a place of its own, and what it drops leaves less room for others.
#[tokio::test]
async fn should_leave_less_room_beside_a_document_with_a_place_that_drops_much() {
    let mut p = platform_with_lock();
    let contract = shop(&p);
    let who = sender(&mut p, 45, dash_to_credits!(5.0));
    let probe = written(&contract, "memo", &who, "tag").await;
    // More than it is asked for, and less than what makes sure that it pays.
    let needs = (asked(&p, &probe) + cost(&p, &probe)) / 2;
    let poor = sender(&mut p, 60, needs);
    let mut offered = vec![written(&contract, "memo", &poor, "tag").await];
    assert_eq!(check_transaction(&p, &offered[0], false), (0, i64::MIN));
    for seed in 0..10 {
        let from = sender(&mut p, 100 + 15 * seed, dash_to_credits!(5.0));
        offered.extend(payments_of(&from, who.identity.id(), 1..23).await);
    }
    for one in &offered[1..] {
        assert_eq!(check_transaction(&p, one, false), (0, 0));
    }
    let taken = |p: &Platform| {
        let waiting = offered.iter().enumerate();
        let waiting = waiting.map(|(at, transaction)| WaitingTransaction {
            transaction,
            witness: &[],
            may_have_place: at == 0,
            is_long: false,
        });
        let draft = OrderDraft {
            protocol_version: PlatformVersion::latest().protocol_version,
            height: next_long_turn(p) + 1,
            time_ms: NOW,
            core_height: 1,
            waiting: &waiting.collect::<Vec<_>>(),
            earlier: EarlierOrders::default(),
        };
        let mut room = ENDLESS;
        let pick = p.pick_for_order(&p.core_rpc, draft, &mut room).unwrap();
        assert_eq!(pick.choices[0], OrderChoice::Taken);
        let taken = pick.choices.iter();
        taken.filter(|one| **one == OrderChoice::Taken).count() as u64
    };
    let before = taken(&p);
    add_many(&p, &contract, "memo", 0..100, who.identity.id());
    let drops = drops(&p, &offered[0], NOW);
    let fewer = drops / run_cost(&p, &offered[1]).total();
    assert!(fewer > 10 && before - taken(&p) >= fewer, "{fewer}");
}

/// What a transition may cost at all does not depend on what has expired.
#[tokio::test]
async fn should_count_the_most_that_a_document_may_drop() {
    let mut p = platform();
    let contract = shop(&p);
    let who = sender(&mut p, 45, dash_to_credits!(5.0));
    let one = note(&contract, &who, "tag").await;
    let costs = PlatformVersion::latest().consensus.ordering.unwrap().costs;
    let before = run_cost(&p, &one);
    let most = (3 * 6 + 32) * u64::from(costs.expired_tree);
    assert_eq!(before.most(), before.total() + most);
    add_notes(&p, &contract, 0..60, who.identity.id());
    assert_eq!(run_cost(&p, &one), before);
}

/// A note finds room in an order that has nothing else in it, however much it has to drop.
#[test]
fn should_always_have_room_for_a_document_of_the_usual_kind() {
    let costs = PlatformVersion::latest().consensus.ordering.unwrap().costs;
    let usual = u64::from(costs.limit - costs.limit / costs.rest_share);
    let cost = |read, drops| RunCost {
        stated: 1_000,
        read,
        drops,
        most_drops: 0,
    };
    assert_eq!(cost(5_000, 7_000).room(&costs), 13_000);
    assert_eq!(cost(5_000, u64::MAX).room(&costs), usual);
    assert!(!cost(5_000, u64::MAX).is_long(&costs));
    // A long one runs beside others, as if it cost no more than anybody can tell.
    assert_eq!(cost(usual, u64::MAX).room(&costs), 1_000);
    assert!(!cost(usual, u64::MAX).is_too_long(&costs));
    let most = |most_drops| RunCost {
        most_drops,
        ..cost(5_000, 0)
    };
    let left = u64::from(costs.longest) - 6_000;
    assert!(!most(left).is_too_long(&costs) && most(left + 1).is_too_long(&costs));
    assert!(!most(left + 1).is_long(&costs), "that is for its own work");
}

/// The state is that of the block already, and the storage of what it dropped goes when the node
/// starts again.
#[tokio::test]
async fn should_finish_the_cleanup_after_a_crash_in_the_middle_of_it() {
    let (p, order) = full_shop().await;
    let grove_version = &VERSION.drive.grove_version;
    let root = |p: &Platform| {
        p.drive
            .grove
            .root_hash(None, grove_version)
            .unwrap()
            .unwrap()
    };
    // What the documents of long ago left behind.
    p.drive
        .grove
        .flush_pending_prefix_drops(grove_version)
        .unwrap();
    let state = p.state.load();
    let costs = PlatformVersion::latest().consensus.ordering.unwrap().costs;
    let drops = |one: &Vec<u8>| drops(&p, one, NOW) / u64::from(costs.expired_tree);
    let dropped = bytes_of(&order).iter().map(drops).sum::<u64>() as usize;
    let transaction = p.drive.grove.start_transaction();
    let block = BlockInfo {
        time_ms: NOW,
        height: 3,
        ..Default::default()
    };
    p.process_raw_state_transitions(
        &bytes_of(&order),
        &state,
        &block,
        &transaction,
        PlatformVersion::latest(),
        true,
        None,
    )
    .unwrap();
    p.store_platform_state(&state, Some(&transaction), VERSION)
        .unwrap();
    p.drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .unwrap();
    let before = root(&p);
    let config = p.config.clone();
    drop(state);
    let TempPlatform { platform, tempdir } = p;
    drop(platform);

    let storage = RocksDbStorage::default_rocksdb_with_path(tempdir.path()).unwrap();
    let records = storage.pending_prefix_drop_records().unwrap();
    assert_eq!(records.len(), dropped, "one for each tree");
    for (number, record) in records.iter().take(50).enumerate() {
        storage
            .delete_prefix_ranges(&record.doomed_prefixes)
            .unwrap();
        // It dies before it forgets the last one.
        if number < 49 {
            storage
                .remove_pending_prefix_drop_record(&record.primary_prefix)
                .unwrap();
        }
    }
    drop(storage);

    let p = TempPlatform::open_with_tempdir(tempdir, config);
    assert_eq!(root(&p), before);
    let issues = p
        .drive
        .grove
        .verify_grovedb(None, false, true, grove_version);
    assert!(issues.unwrap().is_empty());
    let again = p.drive.grove.flush_pending_prefix_drops(grove_version);
    assert_eq!(again.unwrap(), Default::default(), "nothing is left");
}

/// What a document drops takes about as long as what it writes, also when its list has far fewer
/// values than the type allows, and when it consumes others.
#[tokio::test]
async fn should_drop_for_no_longer_than_a_document_writes() {
    let mut p = platform();
    let word = |position: u8| json!({ "type": "string", "maxLength": 32, "position": position });
    let tags = json!({
        "type": "array", "maxItems": 4, "position": 3,
        "items": { "type": "string", "minLength": 1, "maxLength": 32 },
    });
    let index = |number: u8| {
        let window = json!({ "on": "$createdAt", "range": 4, "step": 1, "phase": 0, "ttl": 4 });
        json!({
            "name": format!("index{number}"), "timeRange": window,
            "properties": [
                { "$createdAt": "asc" }, { "tags": "asc" }, { format!("word{number}"): "asc" },
            ],
        })
    };
    let content = json!({
        "$formatVersion": "1",
        "id": Identifier::from([1; 32]),
        "ownerId": Identifier::from([1; 32]),
        "version": 1,
        "documentSchemas": { "note": {
            "type": "object",
            "properties": { "word0": word(0), "word1": word(1), "word2": word(2), "tags": tags },
            "indices": [index(0), index(1), index(2)],
            "required": ["$createdAt", "word0", "word1", "word2", "tags"],
            "additionalProperties": false,
        } },
    });
    let contract = DataContract::from_json(content, true, VERSION).unwrap();
    p.drive
        .insert_contract(&contract, BlockInfo::default(), true, None, VERSION)
        .unwrap();
    let document_type = contract.document_type_for_name("note").unwrap();
    let text = |text: String| Value::Text(text);
    let properties = |seed: u32, count: u32| {
        let words = (0..3).map(|word| (format!("word{word}"), text(format!("{seed}-{word}"))));
        let tags = (0..count).map(|tag| text(format!("{seed}-{tag}")));
        let tags = ("tags".to_string(), Value::Array(tags.collect()));
        words.chain([tags]).collect::<BTreeMap<_, _>>()
    };
    for seed in 0..20_u32 {
        let document = DocumentV0 {
            id: hash_single(seed.to_be_bytes()).into(),
            owner_id: Identifier::from([2; 32]),
            properties: properties(seed, 4),
            ..Default::default()
        };
        add_old(&p, (&contract, document_type), document, OLD);
    }
    let costs = PlatformVersion::latest().consensus.ordering.unwrap().costs;
    let floor = 32 * u64::from(costs.expired_tree);
    let who = sender(&mut p, 45, dash_to_credits!(5.0));
    for count in [1, 2, 4] {
        let mut document: Document = DocumentV0 {
            owner_id: who.identity.id(),
            properties: properties(100, count),
            revision: Some(1),
            ..Default::default()
        }
        .into();
        document
            .set_id_for_creation(document_type, &[3; 32], 1, VERSION)
            .unwrap();
        let create = BatchTransition::new_document_creation_transition_from_document(
            document,
            document_type,
            [3; 32],
            &who.critical_key,
            1,
            0,
            None,
            &who.signer,
            VERSION,
            None,
        );
        let create = create.await.unwrap().serialize_to_bytes().unwrap();
        let (own, drops) = (run_cost(&p, &create), drops(&p, &create, NOW));
        assert!(
            drops > floor && drops <= own.total() * 11 / 10 + floor,
            "{own:?} {drops}"
        );
    }
}
