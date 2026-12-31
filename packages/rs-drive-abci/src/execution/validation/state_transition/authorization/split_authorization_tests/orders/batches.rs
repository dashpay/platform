//! Orders with batches of several items, of which all are done or none.

use super::*;
use crate::execution::engine::order_rules::tests::owed;
use crate::execution::validation::state_transition::tests::setup_identity_without_adding_it;
use dpp::consensus::basic::state_transition::{
    StateTransitionMaxExpiringTreesExceededError, StateTransitionMaxExpiringWeightExceededError,
};
use dpp::data_contract::accessors::v0::DataContractV0Setters;
use dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
use dpp::data_contract::config::fee_shares::{
    ContractFeeShareAllocation, ContractFeeShareOffer, ContractFeeShares,
};
use dpp::data_contract::document_type::methods::DocumentTypeBasicMethods;
use dpp::document::DocumentV0Getters;
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::state_transition::batch_transition::batched_transition::share_transition::ShareTransition;
use dpp::state_transition::batch_transition::share_base_transition::v0::ShareBaseTransitionV0;
use dpp::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
use dpp::state_transition::batch_transition::share_purchase_transition::v0::SharePurchaseTransitionV0;
use dpp::state_transition::batch_transition::share_purchase_transition::SharePurchaseTransition;
use dpp::state_transition::batch_transition::share_set_price_transition::v0::ShareSetPriceTransitionV0;
use dpp::state_transition::batch_transition::share_set_price_transition::ShareSetPriceTransition;
use dpp::ProtocolError;
use drive::drive::system::block_schedule::{BlockRulesV0, BlockSchedule, BlockScheduleV0};
use drive::drive::RootTree;
use drive::util::batch::drive_op_batch::ContractFeePotOperationType;
use drive::util::batch::DriveOperation;
use tenderdash_abci::proto::google::protobuf::Timestamp;

/// An index over 24 windows with nine properties below creates 504 trees and entries.
fn wide(p: &Platform, indexes: u32, expires: bool) -> DataContract {
    wide_over(p, indexes, 24, expires)
}

/// The same over so many windows.
fn wide_over(p: &Platform, indexes: u32, windows: u32, expires: bool) -> DataContract {
    with_indexes(p, indexes, windows, expires, false)
}

/// The windows of these may expire, or the documents themselves after an hour.
fn with_indexes(
    p: &Platform,
    indexes: u32,
    windows: u32,
    expires: bool,
    is_brief: bool,
) -> DataContract {
    let range = 100 * windows;
    let index = |place: u32| {
        let below = (0..9).map(|word| json!({ format!("word{word}"): "asc" }));
        let properties = [json!({ "$createdAt": "asc" })].into_iter().chain(below);
        let mut window = json!({ "on": "$createdAt", "range": range, "step": 100, "phase": place });
        if expires {
            window["ttl"] = range.into();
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
        "id": Identifier::from([2; 32]),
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
    if is_brief {
        content["documentSchemas"]["note"]["ttl"] = 3_600.into();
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
    signed_with(who, items, 0).await
}

async fn signed_with(who: &Sender, items: Vec<BatchedTransition>, increase: u16) -> Vec<u8> {
    let batch = BatchTransitionV1 {
        owner_id: who.identity.id(),
        transitions: items,
        user_fee_increase: increase,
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

/// The replacement of the first one, with the same words.
async fn replacement(contract: &DataContract, who: &Sender) -> Vec<u8> {
    let mut document = wide_note(contract, who, 1);
    document.set_revision(Some(2));
    let replace = BatchTransition::new_document_replacement_transition_from_document(
        document,
        contract.document_type_for_name("note").unwrap(),
        &who.critical_key,
        1,
        0,
        None,
        &who.signer,
        PlatformVersion::latest(),
        None,
    );
    replace.await.unwrap().serialize_to_bytes().unwrap()
}

/// The first one, as a block wrote it.
fn store(p: &Platform, contract: &DataContract, who: &Sender) {
    let mut document = wide_note(contract, who, 1);
    document.set_created_at(Some(1_000_000));
    let info = DocumentAndContractInfo {
        owned_document_info: OwnedDocumentInfo {
            document_info: DocumentInfo::DocumentRefInfo((&document, None)),
            owner_id: Some(who.identity.id().to_buffer()),
        },
        contract,
        document_type: contract.document_type_for_name("note").unwrap(),
    };
    let block = BlockInfo::default_with_time(1_000_000);
    let version = PlatformVersion::latest();
    p.drive
        .add_document_for_contract(info, false, block, true, None, version)
        .unwrap();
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

/// The documents of one batch that expire may weigh as much as one block deletes. One alone may weigh
/// more, and those that stay weigh nothing.
#[tokio::test]
async fn should_refuse_documents_that_expire_faster_than_blocks_delete_them() {
    let mut p = platform();
    ready(&mut p, PlatformVersion::latest());
    // Ten levels in each window, and the document itself.
    let contract = with_indexes(&p, 2, 7, false, true);
    let who = sender(&mut p, 45, dash_to_credits!(50.0));
    let (two, three) = (
        wide_notes(&contract, &who, 2).await,
        wide_notes(&contract, &who, 3).await,
    );
    let limits = &PlatformVersion::latest().system_limits;
    let most = limits.max_document_expiration_weight_per_block.into();
    let weights = [&two, &three].map(|batch| run_cost(&p, batch).weight);
    assert_eq!(weights, [282, 423]);
    let said = StateTransitionMaxExpiringWeightExceededError::new(423, most);
    let said = ConsensusError::from(said);
    let info = said.response_info_with_item_index(None, PlatformVersion::latest());
    assert_eq!(check_transaction(&p, &two, false), (0, FOR_FEW_ORDERS));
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

    for (indexes, is_brief, count) in [(10, true, 1), (2, false, 3)] {
        let p = platform();
        let contract = with_indexes(&p, indexes, 24, false, is_brief);
        let one = wide_notes(&contract, &who, count).await;
        assert_eq!(run_cost(&p, &one).weight, 0);
    }
}

/// What it takes later blocks to delete a document counts whenever one is written, and not for how long
/// that itself takes.
#[tokio::test]
async fn should_count_the_deletion_of_a_document_that_expires() {
    let count = async |ttl: bool| {
        let mut p = platform();
        let who = sender(&mut p, 45, dash_to_credits!(50.0));
        let contract = with_indexes(&p, 2, 7, false, ttl);
        let create = wide_notes(&contract, &who, 1).await;
        let replace = replacement(&contract, &who).await;
        let change = ContractUserModerationTransitionV0 {
            data_contract_id: contract.id(),
            action: ContractUserModerationAction::ChangeDocumentFields {
                document_type_name: "note".to_string(),
                document_id: Identifier::from([7; 32]),
                fields: Default::default(),
                reason: Default::default(),
            },
            ..Default::default()
        };
        let change = StateTransition::from(ContractUserModerationTransition::V0(change));
        let change = change.serialize_to_bytes().unwrap();
        [create, replace, change].map(|one| run_cost(&p, &one))
    };
    let (stays, expires) = (count(false).await, count(true).await);
    let costs = PlatformVersion::latest().consensus.ordering.unwrap().costs;
    for (stays, expires) in stays.into_iter().zip(expires) {
        // Seven windows of two indexes with ten levels each, and the document.
        assert_eq!(
            (stays.later, expires.later),
            (0, 141 * u64::from(costs.expiring_weight))
        );
        assert_eq!(stays.in_its_own_block(), expires.in_its_own_block());
        assert_eq!(
            expires.with_later_blocks(),
            expires.in_its_own_block() + expires.later
        );
    }
}

/// A type from before there was a limit can have documents that take later blocks longer to remove than a
/// transition may take. Whoever wrote one can still replace it.
#[tokio::test]
async fn should_replace_the_largest_document_of_an_older_type() {
    let mut p = platform();
    ready(&mut p, PlatformVersion::latest());
    let contract = with_indexes(&p, 10, 24, true, true);
    let who = sender(&mut p, 45, dash_to_credits!(50.0));
    let version = PlatformVersion::latest();
    store(&p, &contract, &who);
    let replace = replacement(&contract, &who).await;
    let (own, longest) = (
        run_cost(&p, &replace),
        version.consensus.ordering.unwrap().costs.longest,
    );
    assert_eq!((own.trees, own.weight), (5_040, 0));
    assert!(own.in_its_own_block() <= longest.into(), "{own:?}");
    assert!(own.with_later_blocks() > longest.into(), "{own:?}");
    assert_eq!(check_transaction(&p, &replace, false), (0, FOR_FEW_ORDERS));
    let turn = next_long_turn(&p);
    let chosen = choose_for(&p, turn, ENDLESS, &[&replace], EarlierOrders::default());
    assert_eq!(chosen, [0]);
    let order = order_of(&mut p, &[replace]);
    let order = in_turn(&p, order);
    let app = ConsensusAbciApplication::new(&p.platform);
    let built = complete(&app, &order, &NOTHING, &go_on).unwrap();
    assert_eq!(kept(&built), [0]);
    assert_eq!(built.tx_results[0].code, 0, "{:?}", built.tx_results[0]);
}

/// Those that create many trees which expire have only each fourth turn of those that take long, and
/// others go meanwhile.
#[tokio::test]
async fn should_give_fewer_turns_to_what_creates_many_trees() {
    let mut p = platform();
    ready(&mut p, PlatformVersion::latest());
    let contract = wide(&p, 1, true);
    let who = sender(&mut p, 45, dash_to_credits!(50.0));
    let other = sender(&mut p, 60, dash_to_credits!(50.0));
    let many = wide_notes(&contract, &who, 2).await;
    let few = wide_notes(&contract, &other, 1).await;
    let version = PlatformVersion::latest();
    let own = [&many, &few].map(|one| run_cost(&p, one));
    assert_eq!(own.map(|own| own.trees), [1_008, 504]);
    assert_eq!(own.map(|own| own.has_many_trees(version)), [true, false]);
    for one in [&many, &few] {
        assert_eq!(check_transaction(&p, one, false), (0, FOR_FEW_ORDERS));
    }
    let waiting = [&many[..], &few[..]];
    let turn = next_long_turn(&p);
    for (height, expected) in [
        (turn, vec![0]),
        (turn + 1, vec![]),
        (turn + 8, vec![1]),
        (turn + 16, vec![1]),
        (turn + 24, vec![1]),
        (turn + 32, vec![0]),
    ] {
        let chosen = choose_for(&p, height, ENDLESS, &waiting, EarlierOrders::default());
        assert_eq!(chosen, expected, "{height}");
    }

    // Whoever orders it earlier, no block runs it, and nobody is to blame.
    let ordered = [many, few];
    let order = order_of(&mut p, &ordered);
    let height = turn - 8;
    fast_forward_to_block(&p, 1_003_000, height - 1, 42, 0, false);
    let order = RequestProcessProposal {
        height: height as i64,
        ..order
    };
    let app = ConsensusAbciApplication::new(&p.platform);
    let built = complete(&app, &order, &NOTHING, &go_on).unwrap();
    assert_eq!(kept(&built), [1]);
    assert_eq!(crowded_out_at(&p, height, &ordered, &[1]), [0]);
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
    signed(who, post_items(contract, who, names, 1).await).await
}

async fn post_items(
    contract: &DataContract,
    who: &Sender,
    names: &[String],
    first: u8,
) -> Vec<BatchedTransition> {
    let version = PlatformVersion::latest();
    let document_type = contract.document_type_for_name("post").unwrap();
    let mut items = Vec::new();
    for (number, name) in (first..).zip(names) {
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
    items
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

/// A block that had to undo many batches of several items runs all the others too, also one of the same
/// owner, and each that failed pays.
#[tokio::test]
async fn should_run_every_batch_after_those_a_block_had_to_undo() {
    let mut p = platform_with_lock();
    let contract = forum(&p);
    let mut all = failing_batches(&mut p, &contract, 9).await;
    let who = sender(&mut p, 300, dash_to_credits!(5.0));
    for (first, names) in [(1, ["a", "b"]), (3, ["c", "c"]), (5, ["d", "e"])] {
        let items = post_items(&contract, &who, &names.map(String::from), first).await;
        all.push(signed(&who, items).await);
    }
    let order = order_of(&mut p, &all);
    let app = ConsensusAbciApplication::new(&p.platform);
    let built = complete(&app, &order, &NOTHING, &go_on).unwrap();
    assert_eq!(kept(&built), (0..all.len()).collect::<Vec<_>>());
    let ran: Vec<_> = built.tx_results.iter().map(|one| one.code == 0).collect();
    let mut expected = vec![false; 9];
    expected.extend([true, false, true]);
    assert_eq!(ran, expected);
    assert!(built.tx_results.iter().all(|one| one.gas_used > 0));
}

/// A contract whose owner has all shares of its fees and offers them for this price each.
fn shares_for_sale(p: &Platform, seller: &Sender, price: Credits) -> DataContract {
    let mut contract = forum(p);
    let seller = seller.identity.id();
    contract.set_id(Identifier::from([2; 32]));
    contract.set_owner_id(seller);
    let shares = ContractFeeShares::V0(ContractFeeSharesV0 {
        total: 100,
        locked_until: None,
        allocations: vec![ContractFeeShareAllocation {
            identity: seller,
            shares: 100,
            release: None,
        }],
    });
    contract.set_config(contract.config().clone().with_fee_shares(Some(shares)));
    let inserted = p
        .drive
        .insert_contract(&contract, BlockInfo::default(), true, None, VERSION);
    inserted.unwrap();
    let offer = ContractFeePotOperationType::SetFeeShareOffer {
        contract_id: contract.id(),
        seller_id: seller,
        offer: ContractFeeShareOffer {
            shares: 100,
            price_per_share: price,
        },
    };
    let offer = vec![DriveOperation::ContractFeePotOperation(offer)];
    let written = p
        .drive
        .apply_drive_operations(offer, true, &BlockInfo::default(), None, VERSION);
    written.unwrap();
    contract
}

/// Of the shares of its owner.
fn share_item(contract: &DataContract, nonce: IdentityNonce) -> ShareBaseTransition {
    ShareBaseTransition::V0(ShareBaseTransitionV0 {
        identity_contract_nonce: nonce,
        data_contract_id: contract.id(),
    })
}

/// One share in each item, for which its buyer agrees to pay so much.
async fn purchases(
    contract: &DataContract,
    who: &Sender,
    agreed: Credits,
    nonces: std::ops::Range<IdentityNonce>,
) -> Vec<u8> {
    let items = nonces.map(|nonce| {
        let purchase = SharePurchaseTransition::V0(SharePurchaseTransitionV0 {
            base: share_item(contract, nonce),
            seller_id: contract.owner_id(),
            shares: 1,
            total_agreed_price: agreed,
        });
        BatchedTransition::Share(ShareTransition::from(purchase))
    });
    signed(who, items.collect()).await
}

const SHARE: Credits = 10_000_000_000;

/// Whoever buys shares of fees needs their price too, whether in one item or in several.
#[tokio::test]
async fn should_count_the_price_of_the_shares_that_somebody_buys() {
    let mut p = platform_with_lock();
    let seller = sender(&mut p, 45, dash_to_credits!(5.0));
    let contract = shares_for_sale(&p, &seller, SHARE);
    let rich = sender(&mut p, 60, dash_to_credits!(5.0));
    let mut seed = 60;
    for count in [1, 2] {
        let nonces = 1..1 + count;
        let one = purchases(&contract, &rich, SHARE, nonces.clone()).await;
        let (least, enough) = (asked(&p, &one), cost(&p, &one));
        assert!(least > count * SHARE && enough > least);
        let cases = [
            (enough, Some(Standing::Funded)),
            (enough - 1, Some(Standing::Doubtful)),
            (least, Some(Standing::Doubtful)),
            // The fees, but not the price.
            (least - 1, None),
            (enough - count * SHARE, None),
        ];
        for (balance, expected) in cases {
            seed += 15;
            let who = sender(&mut p, seed, balance);
            let one = purchases(&contract, &who, SHARE, nonces.clone()).await;
            match expected {
                Some(expected) => assert_eq!(standing(&p, &one), expected, "{count} {balance}"),
                None => assert_eq!(check_transaction(&p, &one, false).0, 40210, "{balance}"),
            }
        }
    }
    // Both together need twice as much.
    let one = purchases(&contract, &rich, SHARE, 1..2).await;
    let (least, enough) = (asked(&p, &one), cost(&p, &one));
    for (balance, expected) in [
        (enough, [true, false]),
        (2 * least - 1, [true, false]),
        (2 * enough, [true, true]),
    ] {
        seed += 15;
        let who = sender(&mut p, seed, balance);
        let both = [
            purchases(&contract, &who, SHARE, 1..2).await,
            purchases(&contract, &who, SHARE, 2..3).await,
        ];
        assert_eq!(picks(&p, &both, &[], &[]), expected, "{balance}");
    }
}

/// The seller may ask for as much as the buyer agreed to until the block runs, and nobody pays for the
/// refusal if the buyer does not have it. So the buyer needs that much to be sure.
#[tokio::test]
async fn should_need_all_that_a_buyer_of_shares_agreed_to_pay() {
    let mut p = platform_with_lock();
    let seller = sender(&mut p, 45, dash_to_credits!(5.0));
    let contract = shares_for_sale(&p, &seller, SHARE);
    let rich = sender(&mut p, 60, dash_to_credits!(5.0));
    let mut seed = 60;
    for count in [1, 2] {
        let nonces = 1..1 + count;
        let same = purchases(&contract, &rich, SHARE, nonces.clone()).await;
        let enough = cost(&p, &same);
        let more = purchases(&contract, &rich, 3 * SHARE, nonces.clone()).await;
        // The number is longer, so its byte costs something too.
        let rise = cost(&p, &more) - enough;
        assert!((2 * count * SHARE..2 * count * SHARE + 10_000_000).contains(&rise));
        assert!(asked(&p, &more) < asked(&p, &same) + 10_000_000);
        let cases = [
            (enough + rise, Standing::Funded),
            (enough + rise - 1, Standing::Doubtful),
            (enough + 10_000_000, Standing::Doubtful),
        ];
        for (balance, expected) in cases {
            seed += 15;
            let who = sender(&mut p, seed, balance);
            let one = purchases(&contract, &who, 3 * SHARE, nonces.clone()).await;
            assert_eq!(standing(&p, &one), expected, "{count} {balance}");
        }
    }

    // What happens to one that is not sure.
    let one = purchases(&contract, &rich, SHARE, 1..2).await;
    let enough = cost(&p, &one);
    let poor = sender(&mut p, 900, enough + 10_000_000);
    let purchase = purchases(&contract, &poor, 3 * SHARE, 1..2).await;
    let dearer = ShareSetPriceTransition::V0(ShareSetPriceTransitionV0 {
        base: share_item(&contract, 1),
        offer: Some(ContractFeeShareOffer {
            shares: 100,
            price_per_share: 3 * SHARE,
        }),
    });
    let dearer = signed(
        &seller,
        vec![BatchedTransition::Share(ShareTransition::from(dearer))],
    )
    .await;
    assert_eq!(standing(&p, &dearer), Standing::Funded);
    assert_eq!(order_and_run(&p, &[purchase.clone()], 0), (1, 0));
    assert_eq!(order_and_run(&p, &[dearer, purchase], 0), (2, 1));
}

/// Posts whose rarity the next block draws, or that may name one.
fn posts_with_a_rarity(p: &Platform, is_drawn: bool) -> DataContract {
    let mut rarity = json!({ "type": "integer", "minimum": 1, "maximum": 100, "position": 1 });
    if is_drawn {
        rarity["generatedFrom"] = json!({ "function": "sys.random.uniform", "params": [] });
    }
    let id = Identifier::from([5 + u8::from(is_drawn); 32]);
    let content = json!({
        "$formatVersion": "1", "id": id, "ownerId": id, "version": 1,
        "documentSchemas": { "post": {
            "type": "object",
            "properties": {
                "name": { "type": "string", "maxLength": 9, "position": 0 },
                "rarity": rarity,
            },
            "required": ["name"],
            "additionalProperties": false,
        } },
    });
    let contract = DataContract::from_json(content, true, PlatformVersion::latest()).unwrap();
    let post = contract.document_type_for_name("post").unwrap();
    assert_eq!(post.random_draw_work() > 0, is_drawn);
    p.drive
        .insert_contract(
            &contract,
            BlockInfo::default(),
            true,
            None,
            PlatformVersion::latest(),
        )
        .unwrap();
    contract
}

/// Somebody whose key may pay so much.
fn with_a_budget(p: &Platform, seed: u64, credits: Credits, budget: Credits) -> Sender {
    let (mut identity, signer, key) = setup_identity_without_adding_it(seed, credits);
    identity.add_public_key(key.clone().with_limits(Some(budget), None));
    let block = BlockInfo::default();
    p.drive
        .add_new_identity(
            identity.clone(),
            false,
            &block,
            true,
            None,
            PlatformVersion::latest(),
        )
        .unwrap();
    Sender {
        identity,
        signer,
        critical_key: key.clone(),
        transfer_key: key,
    }
}

/// A batch pays a fixed price for the seed of each draw. Whoever signs it needs that once for each, however
/// much it adds to be first, and so does its key.
#[tokio::test]
async fn should_need_the_price_of_each_seed_once() {
    let mut p = platform_with_lock();
    // The next blocks belong to the same term, or nothing could be drawn.
    let rules = [1; 4].map(|term| BlockRulesV0 {
        term,
        ..Default::default()
    });
    let schedule = BlockSchedule::V0(BlockScheduleV0 {
        block_times_ms: vec![0],
        rules,
        term_since_ms: 0,
    });
    p.drive
        .store_block_schedule(&schedule, None, PlatformVersion::latest())
        .unwrap();
    let [plain, drawn] = [false, true].map(|is_drawn| posts_with_a_rarity(&p, is_drawn));
    let seed_price = PlatformVersion::latest().fee_version.random_draw.seed_price;
    let funds = dash_to_credits!(5.0);
    let rich = with_a_budget(&p, 45, funds, funds);
    let mut seed = 60;
    for count in [1, 2] {
        let price = count * seed_price;
        let names: Vec<_> = (0..count).map(|name| format!("n{name}")).collect();
        for increase in [0, 100] {
            let batch = async |contract: &DataContract, who: &Sender| {
                let items = post_items(contract, who, &names, 1).await;
                signed_with(who, items, increase).await
            };
            let without = owed(&p, &batch(&plain, &rich).await);
            let with = owed(&p, &batch(&drawn, &rich).await);
            assert_eq!(
                (without.len(), with.len()),
                (2, 2),
                "the signer and its key"
            );
            for (without, with) in without.iter().zip(&with) {
                // The rest is the work of the draw.
                let is_price = |more| (price..price + seed_price / 10).contains(&more);
                assert!(is_price(with.0 - without.0), "{without:?} {with:?}");
                assert!(is_price(with.1 - without.1), "{without:?} {with:?}");
            }

            let [(least, enough), (least_budget, enough_budget)] = with[..] else {
                panic!("the signer and its key");
            };
            let cases = [
                ((enough, funds), Some(Standing::Funded)),
                ((enough - 1, funds), Some(Standing::Doubtful)),
                ((least - 1, funds), None),
                ((enough - price, funds), None),
                ((funds, enough_budget), Some(Standing::Funded)),
                ((funds, least_budget - 1), None),
                ((funds, enough_budget - price), None),
            ];
            for ((balance, budget), expected) in cases {
                seed += 15;
                let who = with_a_budget(&p, seed, balance, budget);
                let one = batch(&drawn, &who).await;
                match expected {
                    Some(expected) => {
                        assert_eq!(standing(&p, &one), expected, "{balance} {budget}")
                    }
                    None => assert_ne!(check_transaction(&p, &one, false).0, 0, "{balance}"),
                }
            }
        }
        // The balance covers one batch and not both.
        let who = sender(&mut p, 1_000 + 15 * count, 0);
        let both = async |who: &Sender| {
            let mut both = Vec::new();
            for first in [1, 1 + count as u8] {
                let items = post_items(&drawn, who, &names, first).await;
                both.push(signed(who, items).await);
            }
            both
        };
        let enough = cost(&p, &both(&rich).await[0]);
        let add = |amount| {
            let (id, block) = (who.identity.id().to_buffer(), BlockInfo::default());
            let added = p.drive.add_to_identity_balance(
                id,
                amount,
                &block,
                true,
                None,
                PlatformVersion::latest(),
            );
            added.unwrap();
        };
        add(enough);
        assert_eq!(picks(&p, &both(&who).await, &[], &[]), [true, false]);
        add(enough);
        assert_eq!(picks(&p, &both(&who).await, &[], &[]), [true, true]);
    }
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
    let taken: u64 = taken
        .map(|(one, _)| run_cost(&p, one).with_later_blocks())
        .sum();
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
    assert!(
        own.in_its_own_block() < u64::from(costs.longest) / 8,
        "{own:?}"
    );
    assert!(all.is_too_long(&costs), "{all:?}");
    assert_eq!(check_transaction(&p, &one, false), (0, FOR_FEW_ORDERS));
    let said = StateTransitionTakesTooLongError::new(all.in_its_own_block(), costs.longest.into());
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

/// A batch whose second item fails pays only for what ran, whatever the items behind it would have
/// taken. So one that takes more than the part for batches goes only into one order in eight, unless
/// there is room to spare.
#[tokio::test]
async fn should_take_a_large_batch_into_few_orders_while_others_wait() {
    let mut p = platform_with_lock();
    let contract = forum(&p);
    let who = sender(&mut p, 45, dash_to_credits!(50.0));
    let costs = PlatformVersion::latest().consensus.ordering.unwrap().costs;
    // What names these posts have takes none of the time, and their size does.
    let other = wide_over(&p, 1, 12, false);
    let mut items = post_items(&contract, &who, &["x".to_string(), "x".to_string()], 1).await;
    items.extend(creation(&other, &who, 1).await);
    let large = signed(&who, items).await;
    let own = run_cost(&p, &large);
    assert!(
        !own.is_long(&costs) && own.with_later_blocks() > cost_limit() / 3,
        "{own:?}"
    );
    assert_eq!(check_transaction(&p, &large, false), (0, 0));
    let to = sender(&mut p, 900, dash_to_credits!(1.0)).identity.id();
    let mut all = vec![large.clone()];
    for seed in 0..100 {
        let who = sender(&mut p, 1_000 + 15 * seed, dash_to_credits!(5.0));
        all.push(payment(&who, to, 1_000_000, 1).await.transaction);
    }
    for one in &all[1..] {
        assert_eq!(check_transaction(&p, one, false), (0, 0));
    }
    let waiting: Vec<_> = all.iter().map(Vec::as_slice).collect();
    let taken = |height, waiting: &[&[u8]]| {
        let chosen = choose_for(&p, height, ENDLESS, waiting, EarlierOrders::default());
        (chosen.contains(&0), chosen.len())
    };
    for height in 9..=16 {
        let (is_in, count) = taken(height, &waiting);
        assert_eq!(is_in, height == 12, "{height}");
        assert!(is_in || count > 80, "{count}");
        assert_eq!(taken(height, &waiting[..1]), (true, 1));
    }

    // A small one in front does not take the turn, and a second large one waits for the next.
    let other_sender = sender(&mut p, 60, dash_to_credits!(50.0));
    let small = posts(
        &contract,
        &other_sender,
        &["y".to_string(), "z".to_string()],
    )
    .await;
    let mut items = post_items(&contract, &other_sender, &["v".to_string()], 1).await;
    items.extend(creation(&other, &other_sender, 1).await);
    let second = signed(&other_sender, items).await;
    for one in [&small, &second] {
        assert_eq!(check_transaction(&p, one, false), (0, 0));
    }
    let both = [vec![&small[..], &large[..]], waiting.clone()].concat();
    let chosen = choose_for(&p, 12, ENDLESS, &both, EarlierOrders::default());
    assert!(chosen.starts_with(&[0, 1]), "{chosen:?}");
    let both = [vec![&large[..], &second[..]], waiting[1..].to_vec()].concat();
    let chosen = choose_for(&p, 12, ENDLESS, &both, EarlierOrders::default());
    assert!(chosen.contains(&0) && !chosen.contains(&1), "{chosen:?}");
    // Nobody waits longer because it is not sure that somebody pays.
    let least = asked(&p, &large);
    let poor = sender(&mut p, 75, least);
    let mut items = post_items(&contract, &poor, &["x".to_string(), "x".to_string()], 1).await;
    items.extend(creation(&other, &poor, 1).await);
    let doubtful = signed(&poor, items).await;
    assert_eq!(check_transaction(&p, &doubtful, false), (0, i64::MIN));
    for height in 9..=16 {
        let chosen = choose_for(&p, height, ENDLESS, &[&doubtful], EarlierOrders::default());
        assert_eq!(chosen, [0], "{height}");
    }

    // The block undoes it, and its sender pays little.
    let before = dash_to_credits!(50.0);
    let (results, _, left) = after_a_block(&p, &contract, &who, std::slice::from_ref(&large), &[]);
    assert_matches!(
        results.as_slice(),
        [StateTransitionExecutionResult::PaidConsensusError { .. }]
    );
    println!(
        "LARGE {own:?} pays {} of {}",
        before - left,
        asked(&p, &large)
    );
}

/// What ten blocks brought in which seven identities always had a failing batch waiting.
#[derive(Debug, Default)]
struct TenBlocks {
    /// How many blocks each batch of others waited, or nothing when it is waiting still.
    waited: Vec<Option<u64>>,
    /// The payments in the smallest order.
    fewest_payments: usize,
    /// What the seven paid.
    paid: Credits,
    refused: usize,
}

/// Ten orders and their blocks. Each time all seven come back at once, and somebody else sends a batch
/// and a hundred payments wait. Whoever bids more goes first, then whoever came first.
async fn ten_blocks(bid: u16) -> TenBlocks {
    let mut p = platform_with_lock();
    let contract = forum(&p);
    let mut bad = Vec::new();
    for seed in 0..7 {
        bad.push(sender(&mut p, 45 + 15 * seed, dash_to_credits!(5.0)));
    }
    let to = sender(&mut p, 900, dash_to_credits!(1.0)).identity.id();
    let (mut honest, mut payers) = (Vec::new(), Vec::new());
    for seed in 0..10 {
        let who = sender(&mut p, 300 + 15 * seed, dash_to_credits!(5.0));
        let names = [format!("a{seed}"), format!("b{seed}")];
        honest.push(posts(&contract, &who, &names).await);
    }
    for seed in 0..100 {
        payers.push(sender(&mut p, 1_000 + 15 * seed, dash_to_credits!(5.0)));
    }
    ready(&mut p, PlatformVersion::latest());
    let balances = |p: &Platform| -> Credits {
        let each = bad.iter().map(|who| {
            let id = who.identity.id().to_buffer();
            let balance = p.drive.fetch_identity_balance(id, None, VERSION);
            balance.unwrap().unwrap()
        });
        each.sum()
    };
    let before = balances(&p);
    let mut result = TenBlocks {
        waited: vec![None; honest.len()],
        fewest_payments: usize::MAX,
        ..Default::default()
    };
    // With each one that waits: what it bids, when it came, and whose it is.
    let mut waiting: Vec<(u16, u64, Option<usize>, Vec<u8>)> = Vec::new();
    let mut left_out = Vec::new();
    for round in 0..10 {
        for (place, who) in bad.iter().enumerate() {
            if waiting.iter().all(|one| one.2 != Some(place)) {
                let name = format!("x{place}");
                let first = 2 * round as u8 + 1;
                let items = post_items(&contract, who, &[name.clone(), name], first).await;
                waiting.push((bid, round, Some(place), signed_with(who, items, bid).await));
            }
        }
        waiting.push((0, round, None, honest[round as usize].clone()));
        waiting.sort_by_key(|(bid, came, ..)| (u16::MAX - bid, *came));
        let batches = waiting.len();
        let mut all: Vec<_> = waiting.iter().map(|one| one.3.clone()).collect();
        for who in &payers {
            let one = payment(who, to, 1_000_000, round + 1).await;
            all.push(one.transaction);
        }
        let picked = picks(&p, &all, &[], &left_out);
        let payments = picked[batches..].iter().filter(|one| **one).count();
        result.fewest_payments = result.fewest_payments.min(payments);
        let ordered = all.iter().zip(picked).filter(|(_, one)| *one);
        let ordered: Vec<_> = ordered.map(|(one, _)| one.clone()).collect();

        let raw = ordered.iter().map(|one| RawStateTransition {
            transaction: one.clone(),
            witness: None,
        });
        let mut order = process_at(&raw.collect::<Vec<_>>(), PlatformVersion::latest());
        order.height = 3 + round as i64;
        order.time = Some(Timestamp {
            seconds: 1_006 + round as i64,
            nanos: 0,
        });
        let app = ConsensusAbciApplication::new(&p.platform);
        let built = complete(&app, &order, &NOTHING, &go_on).unwrap();
        let block = only(&order, &kept(&built));
        app.adopt_block(&block).unwrap();
        let vote = RequestExtendVote {
            hash: block.hash.clone(),
            height: block.height,
            round: 0,
        };
        app.extend_vote(vote).unwrap();
        app.finalize_block(finalize(&p, &block, built.app_hash.clone()))
            .unwrap();

        let mut results = vec![None; ordered.len()];
        for (place, ran) in kept(&built).into_iter().zip(&built.tx_results) {
            results[place] = Some(ran.code);
            result.refused += usize::from(ran.code != 0);
            let at = honest.iter().position(|one| *one == ordered[place]);
            if let Some(at) = at {
                assert_eq!(ran.code, 0);
                result.waited[at] = Some(round - at as u64);
            }
            waiting.retain(|one| one.3 != ordered[place]);
        }
        let crowded = crowded_out_after(&p, order.height as u64, &ordered, &results);
        let missing = (0..ordered.len()).filter(|place| results[*place].is_none());
        let blamed = missing.filter(|place| !crowded.contains(place));
        left_out.extend(blamed.map(|place| ordered[place].clone()));
        assert!(left_out.is_empty());
    }
    result.paid = before - balances(&p);
    result
}

/// Whoever comes back with a failing batch each time stands behind the others who came before, so these
/// wait for one block. With a higher bid the others wait, unless they bid more too, for as long as
/// somebody pays for as many refusals as an order has room for. The payments go on either way.
#[tokio::test]
async fn should_let_failing_batches_delay_others_only_for_as_long_as_they_pay() {
    let same = ten_blocks(0).await;
    let higher = ten_blocks(100).await;
    // The last one has come too late.
    let (last, others) = same.waited.split_last().unwrap();
    assert!(others.iter().all(|waited| *waited == Some(1)), "{same:?}");
    assert!(last.is_none() && higher.waited.iter().all(Option::is_none));
    assert_eq!((same.refused, higher.refused), (51, 60));
    assert!(same.paid > 0 && higher.paid > same.paid, "{higher:?}");
    assert!(same.fewest_payments.min(higher.fewest_payments) > 50);
}
