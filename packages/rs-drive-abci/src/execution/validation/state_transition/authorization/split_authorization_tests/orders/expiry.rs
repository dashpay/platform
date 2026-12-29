//! Orders whose documents create what expires, and blocks that remove it.

use super::*;
use crate::test::helpers::setup::TempPlatform;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::version::OrderCosts;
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

/// An order of documents, some of them in windows, and a state with windows that its block removes.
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

/// How many trees a block without transactions removes.
fn dropped_at_the_end(p: &Platform) -> u32 {
    let version = PlatformVersion::latest();
    let transaction = p.drive.grove.start_transaction();
    let most = version.system_limits.max_time_range_ttl_drops_per_block;
    let block = BlockInfo::default_with_time(NOW);
    let drained =
        p.drive
            .drain_due_time_range_windows(&block, most.unwrap(), Some(&transaction), version);
    drained.unwrap().dropped_trees
}

#[tokio::test]
async fn should_remove_the_same_of_what_has_expired_wherever_a_block_runs() {
    let (p, order) = full_shop().await;
    let all = bytes_of(&order);
    let app = ConsensusAbciApplication::new(&p.platform);
    // It is stopped in the middle, and begins again.
    let ends = |place: usize| match place {
        2 => NextTransaction::Stop,
        _ => NextTransaction::Run,
    };
    let stopped = complete(&app, &order, &NOTHING, &ends);
    assert!(stopped.is_err());
    let built = complete(&app, &order, &NOTHING, &go_on).unwrap();
    assert_eq!(kept(&built), [0, 1, 2, 3]);
    assert!(dropped_at_the_end(&p) > 0);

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

fn costs() -> OrderCosts {
    PlatformVersion::latest().consensus.ordering.unwrap().costs
}

/// Whoever creates trees in windows that expire counts the time of a later block to remove them, and
/// what has expired already does not matter.
#[tokio::test]
async fn should_count_what_documents_create_that_expires() {
    let mut p = platform();
    let contract = shop(&p);
    let who = sender(&mut p, 45, dash_to_credits!(5.0));
    let one = note(&contract, &who, "tag").await;
    let own = run_cost(&p, &one);
    // Three windows, in each a tree for the names, one for the tag, one for the names below, and one
    // for the text with its entries, and an entry of the queue.
    assert_eq!(own.trees, 3 * (6 + 1));
    let levels = 3 * 3 * u64::from(costs().index_level_written);
    assert!(own.in_its_own_block() >= levels, "{own:?}");
    // The note itself stays, so later blocks only remove the windows.
    assert_eq!(own.later, own.trees * u64::from(costs().expiring_tree));
    add_notes(&p, &contract, 0..60, who.identity.id());
    assert_eq!(run_cost(&p, &one), own);

    // What consumes three vouchers creates nothing in windows.
    let consumes = order_of_vouchers(&contract, &who, 3).await;
    assert_eq!(run_cost(&p, &consumes).trees, 0);

    // A change can create as much as a new one, and what goes creates nothing.
    let document_type = contract.document_type_for_name("note").unwrap();
    let document: Document = DocumentV0 {
        id: Identifier::from([1; 32]),
        owner_id: who.identity.id(),
        properties: ["tag", "text"]
            .map(|name| (name.to_string(), Value::Text("new".to_string())))
            .into(),
        revision: Some(2),
        ..Default::default()
    }
    .into();
    let (key, signer) = (&who.critical_key, &who.signer);
    let replace = BatchTransition::new_document_replacement_transition_from_document(
        document.clone(),
        document_type,
        key,
        1,
        0,
        None,
        signer,
        VERSION,
        None,
    );
    let to = Identifier::from([9; 32]);
    let transfer = BatchTransition::new_document_transfer_transition_from_document(
        document.clone(),
        document_type,
        to,
        key,
        1,
        0,
        None,
        signer,
        VERSION,
        None,
    );
    let delete = BatchTransition::new_document_deletion_transition_from_document(
        document,
        document_type,
        key,
        1,
        0,
        None,
        signer,
        VERSION,
        None,
    );
    let all = [
        (replace.await, own.trees),
        (transfer.await, own.trees),
        (delete.await, 0),
    ];
    for (transition, trees) in all {
        let bytes = transition.unwrap().serialize_to_bytes().unwrap();
        assert_eq!(run_cost(&p, &bytes).trees, trees);
    }
}

/// What is dropped frees its storage once the block is committed, and not before: what an open block has
/// written nobody could find there.
#[tokio::test]
async fn should_clean_up_after_the_commit_of_a_block() {
    let (p, order) = full_shop().await;
    p.drive.clean_up_dropped_trees(VERSION).unwrap();
    let app = ConsensusAbciApplication::new(&p.platform);
    let built = complete(&app, &order, &NOTHING, &go_on).unwrap();
    app.adopt_block(&order).unwrap();
    app.extend_vote(RequestExtendVote {
        hash: order.hash.clone(),
        height: order.height,
        round: 0,
    })
    .unwrap();
    let expired = dropped_at_the_end(&p);
    assert!(expired > 0);
    app.finalize_block(finalize(&p, &order, built.app_hash))
        .unwrap();
    assert!(dropped_at_the_end(&p) < expired);
    let left = p.drive.clean_up_dropped_trees(VERSION).unwrap();
    assert_eq!(left.report, Default::default(), "nothing is left");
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
    let most = PlatformVersion::latest()
        .system_limits
        .max_time_range_ttl_drops_per_block;
    let drained = p.drive.drain_due_time_range_windows(
        &block,
        most.unwrap(),
        Some(&transaction),
        PlatformVersion::latest(),
    );
    let dropped = drained.unwrap().dropped_trees as usize;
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
