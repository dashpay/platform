//! What a contract reads of any documents, and writes of its own.

use super::jobs::JOB_FEE;
use super::*;
use dpp::document::{Document as NativeDocument, DocumentV0, DocumentV0Getters, DocumentV0Setters};
use dpp::smart_contract::abi::host::{
    Condition, DocumentQuery, Group, Having, Operator, Order, Select, Start, Window,
    WindowSelection, AVERAGE_SCALE, COUNT_ORDER,
};
use dpp::smart_contract::abi::value::{Document, Properties, Value};
use dpp::smart_contract::abi::Id;
use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use dpp::state_transition::batch_transition::BatchTransition;
use drive::drive::document::query::QueryDocumentsOutcomeV0Methods;
use drive::query::DriveDocumentQuery;

const RECIPIENT_IDENTITY_DOES_NOT_EXIST: u32 = 40216;

pub(super) fn score(player: Id, points: u64) -> Properties {
    [
        ("player".to_string(), Value::Identifier(player)),
        ("points".to_string(), Value::U64(points)),
    ]
    .into_iter()
    .collect()
}

pub(super) fn create(player: Id, points: u64) -> HostRequest {
    HostRequest::CreateDocument {
        document_type: SCORE.to_string(),
        properties: score(player, points),
        storage_payer: StoragePayer::Call,
    }
}

fn all(document_type: &str, select: Select) -> DocumentQuery {
    DocumentQuery {
        contract_id: None,
        document_type: document_type.to_string(),
        select,
        conditions: vec![],
        window: None,
        group_by: vec![],
        having: None,
        order_by: vec![],
        limit: None,
        offset: None,
        start: None,
    }
}

fn scores(select: Select, player: Option<Id>) -> DocumentQuery {
    DocumentQuery {
        conditions: player
            .into_iter()
            .map(|player| Condition {
                property: "player".to_string(),
                operator: Operator::Equal,
                value: Value::Identifier(player),
            })
            .collect(),
        ..all(SCORE, select)
    }
}

fn ascending(property: &str) -> Order {
    Order {
        property: property.to_string(),
        ascending: true,
    }
}

/// The best three groups of the reviews.
fn best(select: Select, group_by: &str, order: &str) -> DocumentQuery {
    DocumentQuery {
        group_by: vec![group_by.to_string()],
        order_by: vec![Order {
            property: order.to_string(),
            ascending: false,
        }],
        limit: Some(3),
        ..all(REVIEW, select)
    }
}

fn review(place: &str, grade: u64, tags: &[&str]) -> Step {
    let tags = tags.iter().map(|tag| Value::Text(tag.to_string()));
    review_with(place, grade, Value::Array(tags.collect()))
}

fn review_with(place: &str, grade: u64, tags: Value) -> Step {
    Step::Ask(HostRequest::CreateDocument {
        document_type: REVIEW.to_string(),
        properties: [
            ("place".to_string(), Value::Text(place.to_string())),
            ("grade".to_string(), Value::U64(grade)),
            ("tags".to_string(), tags),
        ]
        .into_iter()
        .collect(),
        storage_payer: StoragePayer::Call,
    })
}

fn text(text: &str) -> Properties {
    [("text".to_string(), Value::Text(text.to_string()))]
        .into_iter()
        .collect()
}

impl World {
    /// The groups a query returns: a name with a count, or with an average.
    async fn groups(&self, query: DocumentQuery) -> Vec<(String, i128)> {
        let HostResponse::Groups(groups) = self.ask(HostRequest::QueryDocuments(query)).await
        else {
            panic!("expected groups");
        };
        groups
            .into_iter()
            .map(|group| {
                let [Value::Text(name)] = group.key.as_slice() else {
                    panic!("expected the name of a group, got {:?}", group.key);
                };
                let value = group.average.or(group.count.map(Into::into));
                (name.clone(), value.expect("expected a value"))
            })
            .collect()
    }

    async fn create_score(&self, player: Id, points: u64) -> Id {
        match self.ask(create(player, points)).await {
            HostResponse::Id(id) => id,
            other => panic!("expected the id of a document, got {other:?}"),
        }
    }

    async fn score(&self, id: Id) -> Option<Document> {
        let request = HostRequest::GetDocument {
            contract_id: None,
            document_type: SCORE.to_string(),
            id,
        };
        match self.ask(request).await {
            HostResponse::Document(document) => document,
            other => panic!("expected a document, got {other:?}"),
        }
    }

    /// Has the contract create a ware, and returns its id.
    async fn create_ware(&self) -> Id {
        let request = HostRequest::CreateDocument {
            document_type: WARE.to_string(),
            properties: [("text".to_string(), Value::Text("lamp".to_string()))]
                .into_iter()
                .collect(),
            storage_payer: StoragePayer::Call,
        };
        match self.ask(request).await {
            HostResponse::Id(id) => id,
            other => panic!("expected the id of a ware, got {other:?}"),
        }
    }

    async fn ware(&self, id: Id) -> Document {
        let request = HostRequest::GetDocument {
            contract_id: None,
            document_type: WARE.to_string(),
            id,
        };
        match self.ask(request).await {
            HostResponse::Document(Some(document)) => document,
            other => panic!("expected a ware, got {other:?}"),
        }
    }

    /// How many transfers of documents the history of the platform names.
    fn transfers_recorded(&self) -> usize {
        let platform_version = PlatformVersion::latest();
        let drive = &self.platform.drive;
        let history = drive
            .cache
            .system_data_contracts
            .load_document_history(platform_version)
            .expect("expected the contract of the document history");
        let query = DriveDocumentQuery::from_sql_expr(
            "select * from transfer",
            &history,
            None,
            platform_version,
        )
        .expect("expected a query of the transfers");
        let version = Some(platform_version.protocol_version);
        drive
            .query_documents(query, None, false, None, version)
            .expect("expected to query the transfers")
            .documents()
            .len()
    }

    async fn transfer_note(
        &self,
        note: NativeDocument,
        recipient_id: Identifier,
    ) -> StateTransition {
        BatchTransition::new_document_transfer_transition_from_document(
            note,
            self.contract
                .document_type_for_name(NOTE)
                .expect("expected the document type"),
            recipient_id,
            &self.user.key,
            self.user.contract_nonce(),
            0,
            None,
            &self.user.signer,
            PlatformVersion::latest(),
            None,
        )
        .await
        .expect("expected to build the transfer of a note")
    }
}

#[tokio::test]
async fn should_write_its_own_documents_and_see_what_it_wrote() {
    let world = World::new().await;
    let id = world.create_score([1; 32], 40).await;
    let stored = world.score(id).await.expect("expected the document");
    assert_eq!(stored.owner_id, world.id().to_buffer());
    assert_eq!(stored.revision, Some(1));
    assert_eq!(stored.properties, score([1; 32], 40));

    // Within one call, too: the state it reads is the one it has built so far.
    let of_type = |id| (SCORE.to_string(), id);
    let (document_type, id) = of_type(id);
    let call = world
        .call(run(&[
            Step::Ask(HostRequest::ReplaceDocument {
                document_type,
                id,
                revision: None,
                properties: score([1; 32], 55),
                storage_payer: StoragePayer::Call,
            }),
            Step::Ask(HostRequest::QueryDocuments(scores(
                Select::Sum("points".to_string()),
                Some([1; 32]),
            ))),
            Step::Return,
        ]))
        .await;
    assert_eq!(
        call.returned(),
        HostResponse::Groups(vec![Group {
            key: vec![],
            count: None,
            sum: Some(55),
            average: None,
        }])
    );
    assert_eq!(world.score(id).await.expect("stored").revision, Some(2));

    let (document_type, id) = of_type(id);
    let delete = HostRequest::DeleteDocument { document_type, id };
    assert_eq!(world.ask(delete.clone()).await, HostResponse::Done);
    assert_eq!(world.score(id).await, None);
    assert_eq!(
        world.refused(delete).await,
        ContractRequestRefusal::UnknownDocument
    );
}

#[tokio::test]
async fn should_count_and_sum_natively() {
    let world = World::new().await;
    for (player, points) in [([1; 32], 10), ([2; 32], 20), ([1; 32], 5)] {
        world.create_score(player, points).await;
    }
    let both = || Select::CountAndSum("points".to_string());
    let total = |count, sum| {
        HostResponse::Groups(vec![Group {
            key: vec![],
            count: Some(count),
            sum: Some(sum),
            average: None,
        }])
    };
    let of = |player| HostRequest::QueryDocuments(scores(both(), player));
    assert_eq!(world.ask(of(Some([1; 32]))).await, total(2, 15));
    assert_eq!(world.ask(of(Some([2; 32]))).await, total(1, 20));
    assert_eq!(world.ask(of(None)).await, total(3, 35));
    assert_eq!(world.ask(of(Some([3; 32]))).await, total(0, 0));

    let grouped = DocumentQuery {
        conditions: vec![Condition {
            property: "player".to_string(),
            operator: Operator::In,
            value: Value::Array(vec![Value::Identifier([1; 32]), Value::Identifier([2; 32])]),
        }],
        group_by: vec!["player".to_string()],
        ..scores(both(), None)
    };
    let group = |player, count, sum| Group {
        key: vec![Value::Identifier(player)],
        count: Some(count),
        sum: Some(sum),
        average: None,
    };
    assert_eq!(
        world.ask(HostRequest::QueryDocuments(grouped)).await,
        HostResponse::Groups(vec![group([1; 32], 2, 15), group([2; 32], 1, 20)])
    );
}

#[tokio::test]
async fn should_page_through_documents() {
    let world = World::new().await;
    let mut ids = vec![];
    for points in [10, 20, 30] {
        ids.push(world.create_score([1; 32], points).await);
    }
    ids.sort();
    let page = |start| DocumentQuery {
        limit: Some(2),
        order_by: vec![Order {
            property: "$id".to_string(),
            ascending: true,
        }],
        start,
        ..scores(Select::Documents, None)
    };
    let mut found = vec![];
    for start in [None, Some(ids[1])] {
        let query = HostRequest::QueryDocuments(page(start.map(Start::After)));
        let HostResponse::Documents(documents) = world.ask(query).await else {
            panic!("expected documents");
        };
        found.push(
            documents
                .iter()
                .map(|document| document.id)
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(found, [ids[..2].to_vec(), ids[2..].to_vec()]);

    let too_many = DocumentQuery {
        limit: Some(101),
        ..page(None)
    };
    assert_eq!(
        world.refused(HostRequest::QueryDocuments(too_many)).await,
        ContractRequestRefusal::InvalidQuery
    );
}

#[tokio::test]
async fn should_charge_for_checking_a_text_against_the_pattern_of_its_type() {
    let world = World::new().await;
    let platform_version = PlatformVersion::latest();
    let create = |document_type: &str, text: &str| {
        run(&[Step::Ask(HostRequest::CreateDocument {
            document_type: document_type.to_string(),
            properties: [("text".to_string(), Value::Text(text.to_string()))]
                .into_iter()
                .collect(),
            storage_payer: StoragePayer::Call,
        })])
    };
    let units = async |document_type, text| {
        let call = world.call(create(document_type, text)).await;
        assert_success(&call.result);
        call.receipt.expect("expected a receipt").v0().units
    };
    let to_check = |document_type: &str, text: &str| {
        let document_type = world.contract.document_type_for_name(document_type);
        let properties = [("text".to_string(), text.into())].into();
        world
            .contract
            .units_to_check_document(
                document_type.expect("expected the document type"),
                &properties,
                u64::MAX,
                platform_version,
            )
            .expect("expected to count the units")
    };
    let (short, long) = ("a", "abcdefghijklmnopqrstuvwxyz");
    let more_to_check =
        |document_type| to_check(document_type, long) - to_check(document_type, short);
    let without_pattern = units(WARE, long).await - units(WARE, short).await;
    let with_pattern = units(LABEL, long).await - units(LABEL, short).await;
    assert!(more_to_check(LABEL) > 10 * more_to_check(WARE));
    assert_eq!(
        with_pattern - more_to_check(LABEL),
        without_pattern - more_to_check(WARE)
    );

    // Nothing is checked before it is paid for.
    let call = ContractMethodCall {
        max_units: units(LABEL, short).await,
        ..create(LABEL, long)
    };
    let call = world.call(call).await;
    assert_eq!(call.failure(), ContractCallFailure::OutOfUnits);
}

#[tokio::test]
async fn should_refuse_what_the_document_type_does_not_allow() {
    let world = World::new().await;
    let request = |document_type: &str, properties| HostRequest::CreateDocument {
        document_type: document_type.to_string(),
        properties,
        storage_payer: StoragePayer::Call,
    };
    assert_eq!(
        world.refused(request("nothing", score([1; 32], 1))).await,
        ContractRequestRefusal::UnknownDocumentType
    );
    // Above the maximum of the schema, which every writer is held to.
    let call = world
        .call(run(&[Step::Ask(create([1; 32], 1_000_001))]))
        .await;
    assert!(
        matches!(call.failure(), ContractCallFailure::Refused { .. }),
        "{:?}",
        call.failure()
    );
    // A score can not change hands, a note can.
    let transfer = |document_type: &str, id| HostRequest::TransferDocument {
        document_type: document_type.to_string(),
        id,
        recipient: world.user.id().to_buffer(),
        storage_payer: StoragePayer::Call,
    };
    let id = world.create_score([1; 32], 1).await;
    let call = world.call(run(&[Step::Ask(transfer(SCORE, id))])).await;
    assert!(matches!(
        call.failure(),
        ContractCallFailure::Refused { .. }
    ));
    let text = [("text".to_string(), Value::Text("hello".to_string()))];
    let HostResponse::Id(note) = world.ask(request(NOTE, text.into_iter().collect())).await else {
        panic!("expected the id of a note");
    };
    assert_eq!(world.ask(transfer(NOTE, note)).await, HostResponse::Done);
    assert_eq!(
        world.refused(transfer(NOTE, note)).await,
        ContractRequestRefusal::NotOwned
    );
}

/// A schema takes bytes wherever it takes a list, and the state only where the type says so.
#[tokio::test]
async fn should_refuse_a_value_the_state_can_not_hold() {
    let world = World::new().await;
    let write = || [review_with("bar", 1, Value::Bytes(vec![1, 2]))];
    let call = world.call(run(&write())).await;
    assert!(
        matches!(call.failure(), ContractCallFailure::Refused { .. }),
        "{:?}",
        call.failure()
    );

    world.fund(JOB_FEE).await;
    let job = world.job(&write());
    let due_at_ms = job.first_run_ms;
    let job_id = world.schedule(job).await;
    world.block_at(due_at_ms);
    let receipt = world.job_receipt(job_id, 0, 1).expect("expected a receipt");
    assert!(
        matches!(
            receipt.v0().outcome,
            ContractCallOutcome::Failed {
                failure: ContractCallFailure::Refused { .. }
            }
        ),
        "{receipt:?}"
    );
}

#[tokio::test]
async fn should_take_a_document_of_its_own_from_a_user_and_give_it_back() {
    let mut world = World::new().await;
    let other_id = world.add_contract().await;
    let (mut note, create) = world.create_note("mine").await;
    world.succeed(vec![create]);
    note.set_revision(Some(2));
    let note_id = note.id().to_buffer();
    let give = |recipient_id: Identifier| HostRequest::TransferDocument {
        document_type: NOTE.to_string(),
        id: note_id,
        recipient: recipient_id.to_buffer(),
        storage_payer: StoragePayer::Call,
    };
    assert_eq!(
        world.refused(give(world.user.id())).await,
        ContractRequestRefusal::NotOwned
    );

    // Another contract could do nothing with it.
    let astray = world.transfer_note(note.clone(), other_id).await;
    assert_paid_with_code(&world.process(astray), RECIPIENT_IDENTITY_DOES_NOT_EXIST);
    let hand_over = world.transfer_note(note.clone(), world.id()).await;
    world.succeed(vec![hand_over]);

    let call = world.call(run(&[Step::Ask(give(other_id))])).await;
    assert_eq!(
        call.failure(),
        ContractCallFailure::Refused {
            code: RECIPIENT_IDENTITY_DOES_NOT_EXIST
        }
    );
    assert_eq!(world.ask(give(world.user.id())).await, HostResponse::Done);
    assert_eq!(world.transfers_recorded(), 2);

    // It can give the same document away any number of times, in one call too.
    note.set_revision(Some(4));
    let hand_over = world.transfer_note(note.clone(), world.id()).await;
    world.succeed(vec![hand_over]);
    let call = world
        .call(run(&[
            Step::Ask(give(world.id())),
            Step::Ask(give(world.id())),
            Step::Ask(give(world.user.id())),
            Step::Return,
        ]))
        .await;
    assert_eq!(call.returned(), HostResponse::Done);
    assert_eq!(world.transfers_recorded(), 6);
}

#[tokio::test]
async fn should_write_a_document_that_keeps_its_history_twice_in_a_call() {
    let world = World::new().await;
    let id = world.create_ware().await;
    let rename = |text: &str| {
        Step::Ask(HostRequest::ReplaceDocument {
            document_type: WARE.to_string(),
            id,
            revision: None,
            properties: [("text".to_string(), Value::Text(text.to_string()))]
                .into_iter()
                .collect(),
            storage_payer: StoragePayer::Call,
        })
    };
    let call = world
        .call(run(&[rename("chair"), rename("table"), Step::Return]))
        .await;
    assert_eq!(call.returned(), HostResponse::Done);
    let stored = world.ware(id).await;
    assert_eq!(stored.revision, Some(3));
    assert_eq!(stored.properties["text"], Value::Text("table".to_string()));
}

/// At a price of 0, too, for which it gets nothing.
#[tokio::test]
async fn should_be_paid_for_a_document_of_its_own() {
    let platform_version = PlatformVersion::latest();
    for price in [7_000_000, 0] {
        let world = World::new().await;
        let id = world.create_ware().await;
        let ware = |revision| {
            NativeDocument::V0(DocumentV0 {
                id: id.into(),
                owner_id: world.id(),
                revision: Some(revision),
                ..Default::default()
            })
        };
        let document_type = world
            .contract
            .document_type_for_name(WARE)
            .expect("expected the document type");
        let offer = BatchTransition::new_document_update_price_transition_from_document(
            ware(2),
            document_type,
            price,
            &world.owner.key,
            world.owner.contract_nonce(),
            0,
            None,
            &world.owner.signer,
            platform_version,
            Some(StateTransitionCreationOptions {
                signer_identity_id: Some(world.owner.id()),
                ..Default::default()
            }),
        )
        .await
        .expect("expected to build the offer of a ware");
        world.succeed(vec![offer]);

        let purchase = BatchTransition::new_document_purchase_transition_from_document(
            ware(3),
            document_type,
            world.user.id(),
            price,
            &world.user.key,
            world.user.contract_nonce(),
            0,
            None,
            &world.user.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to build the purchase of a ware");
        let (paid_before, held_before) = (world.bucket(MAIN), world.balance(&world.user));
        world.succeed(vec![purchase]);
        assert_eq!(world.bucket(MAIN), paid_before + price);
        assert!(world.balance(&world.user) < held_before - price);

        assert_eq!(world.ware(id).await.owner_id, world.user.id().to_buffer());
    }
}

#[tokio::test]
async fn should_take_no_document_while_it_has_no_code() {
    let world = World::without_code().await;
    let (mut note, create) = world.create_note("mine").await;
    world.succeed(vec![create]);
    note.set_revision(Some(2));
    let hand_over = world.transfer_note(note, world.id()).await;
    assert_paid_with_code(&world.process(hand_over), RECIPIENT_IDENTITY_DOES_NOT_EXIST);
}

#[tokio::test]
async fn should_rank_groups() {
    let world = World::new().await;
    let call = world
        .call(run(&[
            review("attic", 10, &["quiet"]),
            review("attic", 20, &["quiet", "warm"]),
            review("bar", 90, &["loud", "warm"]),
            review("cafe", 40, &["warm"]),
            review("cafe", 41, &[]),
        ]))
        .await;
    assert_success(&call.result);
    let named = |groups: &[(&str, i128)]| -> Vec<_> {
        groups
            .iter()
            .map(|(name, value)| (name.to_string(), *value))
            .collect()
    };

    let by_grade = || best(Select::Average("grade".to_string()), "place", "grade");
    let half = AVERAGE_SCALE / 2;
    let (attic, bar, cafe) = (
        ("attic", 15 * AVERAGE_SCALE),
        ("bar", 90 * AVERAGE_SCALE),
        ("cafe", 40 * AVERAGE_SCALE + half),
    );
    assert_eq!(world.groups(by_grade()).await, named(&[bar, cafe, attic]));
    let second = DocumentQuery {
        limit: Some(1),
        offset: Some(1),
        ..by_grade()
    };
    assert_eq!(world.groups(second).await, named(&[cafe]));
    let good = DocumentQuery {
        having: Some(Having {
            operator: Operator::GreaterThan,
            value: Value::U64(40),
        }),
        ..by_grade()
    };
    assert_eq!(world.groups(good).await, named(&[bar, cafe]));

    let by_tag = || best(Select::Count, "tags", COUNT_ORDER);
    assert_eq!(
        world.groups(by_tag()).await,
        named(&[("warm", 3), ("quiet", 2), ("loud", 1)])
    );

    let unlimited = DocumentQuery {
        limit: None,
        ..by_tag()
    };
    let by_sum = best(Select::Sum("grade".to_string()), "place", "grade");
    let both = best(Select::CountAndSum("grade".to_string()), "place", "grade");
    for query in [unlimited, by_sum, both] {
        assert_eq!(
            world.refused(HostRequest::QueryDocuments(query)).await,
            ContractRequestRefusal::InvalidQuery
        );
    }
}

#[tokio::test]
async fn should_read_one_window_of_time() {
    const DAY_MS: u64 = 24 * HOUR_MS;
    let world = World::new().await;
    let window = |selection| Window {
        property: "$createdAt".to_string(),
        selection,
        grid: None,
    };
    let of = |selection| DocumentQuery {
        window: Some(window(selection)),
        ..best(Select::Count, "place", COUNT_ORDER)
    };
    let first = [
        review("attic", 1, &[]),
        review("attic", 2, &[]),
        review("bar", 3, &[]),
    ];
    assert_success(&world.call(run(&first)).await.result);
    let yesterday = world.now_ms.get() / DAY_MS * DAY_MS;
    let counted = vec![("attic".to_string(), 2), ("bar".to_string(), 1)];
    assert_eq!(
        world.groups(of(WindowSelection::Newest)).await,
        counted.clone()
    );

    world.pass(DAY_MS);
    assert_success(&world.call(run(&[review("cafe", 4, &[])])).await.result);
    assert_eq!(
        world.groups(of(WindowSelection::Newest)).await,
        [("cafe".to_string(), 1)]
    );
    assert_eq!(
        world
            .groups(of(WindowSelection::StartingAt(yesterday)))
            .await,
        counted
    );

    let of_a_type_without = DocumentQuery {
        window: Some(window(WindowSelection::Newest)),
        ..all(SCORE, Select::Count)
    };
    for query in [
        of_a_type_without,
        of(WindowSelection::StartingAt(yesterday + 1)),
        of(WindowSelection::StartingFrom(0)),
    ] {
        assert_eq!(
            world.refused(HostRequest::QueryDocuments(query)).await,
            ContractRequestRefusal::InvalidQuery
        );
    }
}

#[tokio::test]
async fn should_find_documents_by_an_element_of_a_list() {
    let world = World::new().await;
    let created = world
        .call(run(&[
            review("attic", 1, &["quiet", "warm"]),
            review("bar", 2, &["loud"]),
            review("cafe", 3, &["warm"]),
        ]))
        .await;
    assert_success(&created.result);
    let places = |operator, value| {
        let several = operator == Operator::ContainsAny;
        let query = DocumentQuery {
            order_by: several.then(|| ascending("tags")).into_iter().collect(),
            conditions: vec![Condition {
                property: "tags".to_string(),
                operator,
                value,
            }],
            ..all(REVIEW, Select::Documents)
        };
        let world = &world;
        async move {
            let request = HostRequest::QueryDocuments(query);
            let HostResponse::Documents(documents) = world.ask(request).await else {
                panic!("expected documents");
            };
            let mut places: Vec<_> = documents
                .into_iter()
                .map(|document| document.properties["place"].clone())
                .map(|place| match place {
                    Value::Text(place) => place,
                    other => panic!("expected the name of a place, got {other:?}"),
                })
                .collect();
            places.sort();
            places
        }
    };
    let tag = |tag: &str| Value::Text(tag.to_string());
    assert_eq!(
        places(Operator::Contains, tag("warm")).await,
        ["attic", "cafe"]
    );
    assert_eq!(
        places(
            Operator::ContainsAny,
            Value::Array(vec![tag("loud"), tag("quiet")])
        )
        .await,
        ["attic", "bar"]
    );
}

/// Drive looks through the conditions for each property of each index.
#[tokio::test]
async fn should_answer_no_query_of_very_many_parts() {
    let world = World::new().await;
    let limits = &PlatformVersion::latest().system_limits.smart_contracts;
    let limits = &limits.as_ref().expect("expected the limits").call;
    let too_many = usize::from(limits.max_query_clauses) + 1;
    let condition = Condition {
        property: "place".to_string(),
        operator: Operator::Equal,
        value: Value::Text("bar".to_string()),
    };
    let queries = [
        DocumentQuery {
            conditions: vec![condition; too_many],
            ..all(REVIEW, Select::Documents)
        },
        DocumentQuery {
            order_by: vec![ascending("place"); too_many],
            ..all(REVIEW, Select::Documents)
        },
        DocumentQuery {
            group_by: vec!["place".to_string(); too_many],
            ..all(REVIEW, Select::Count)
        },
    ];
    for query in queries {
        assert_eq!(
            world.refused(HostRequest::QueryDocuments(query)).await,
            ContractRequestRefusal::InvalidQuery
        );
    }
}

/// Drive would add up what the groups hold.
#[tokio::test]
async fn should_not_group_by_a_list_what_a_range_narrows() {
    let world = World::new().await;
    for name in ["ash", "elm", "oak"] {
        world
            .ask(HostRequest::CreateDocument {
                document_type: LABEL.to_string(),
                properties: text(name),
                storage_payer: StoragePayer::Call,
            })
            .await;
    }
    let owners = [world.id(), world.user.id()].map(|id| Value::Identifier(id.to_buffer()));
    let by_owner = DocumentQuery {
        conditions: vec![Condition {
            property: "$ownerId".to_string(),
            operator: Operator::In,
            value: Value::Array(owners.to_vec()),
        }],
        group_by: vec!["$ownerId".to_string()],
        ..all(LABEL, Select::Count)
    };
    let mut narrowed = by_owner.clone();
    narrowed.conditions.push(Condition {
        property: "text".to_string(),
        operator: Operator::GreaterThan,
        value: Value::Text("b".to_string()),
    });
    assert_eq!(
        world
            .refused(HostRequest::QueryDocuments(narrowed.clone()))
            .await,
        ContractRequestRefusal::InvalidQuery
    );
    let in_all = DocumentQuery {
        group_by: vec![],
        ..narrowed
    };
    let HostResponse::Groups(groups) = world.ask(HostRequest::QueryDocuments(in_all)).await else {
        panic!("expected groups");
    };
    assert_eq!(groups[0].count, Some(2));
}

#[tokio::test]
async fn should_write_documents_that_expire() {
    let world = World::new().await;
    let remind = HostRequest::CreateDocument {
        document_type: REMINDER.to_string(),
        properties: text("tea"),
        storage_payer: StoragePayer::Call,
    };
    let HostResponse::Id(id) = world.ask(remind).await else {
        panic!("expected the id of a reminder");
    };
    let read = || HostRequest::GetDocument {
        contract_id: None,
        document_type: REMINDER.to_string(),
        id,
    };
    assert!(matches!(
        world.ask(read()).await,
        HostResponse::Document(Some(_))
    ));
    world.pass(HOUR_MS);
    world.expire_documents();
    assert_eq!(world.ask(read()).await, HostResponse::Document(None));
}

#[tokio::test]
async fn should_not_write_a_document_no_transition_could_carry() {
    let world = World::new().await;
    let write = |pages| {
        Step::Ask(HostRequest::CreateDocument {
            document_type: BULK.to_string(),
            properties: (0..pages)
                .map(|page| (format!("page{page}"), Value::Text("x".repeat(PAGE_BYTES))))
                .collect(),
            storage_payer: StoragePayer::Call,
        })
    };
    let fits = ContractMethodCall {
        max_fee: 2 * MAX_FEE,
        ..run(&[write(BULK_PAGES - 2)])
    };
    assert_success(&world.call(fits).await.result);
    let call = world.call(run(&[write(BULK_PAGES)])).await;
    assert!(
        matches!(call.failure(), ContractCallFailure::Refused { .. }),
        "{:?}",
        call.failure()
    );
}

/// The platform writes the properties a type generates into a document of a contract as into one of
/// a user, and holds them to the same limit.
#[tokio::test]
async fn should_refuse_a_document_that_leaves_out_more_generated_text_than_the_limit() {
    const DOCUMENT_GENERATED_PROPERTIES_TOO_LARGE: u32 = 10435;

    let world = World::new().await;
    let write = |text: &str| HostRequest::CreateDocument {
        document_type: ECHO.to_string(),
        properties: self::text(text),
        storage_payer: StoragePayer::Call,
    };
    let HostResponse::Id(id) = world.ask(write("Ab")).await else {
        panic!("expected the id of a document");
    };
    let read = HostRequest::GetDocument {
        contract_id: None,
        document_type: ECHO.to_string(),
        id,
    };
    let HostResponse::Document(Some(document)) = world.ask(read).await else {
        panic!("expected the document");
    };
    let last = format!("echo{}", ECHOES - 1);
    assert_eq!(
        document.properties.get(&last),
        Some(&Value::Text("ab".to_string()))
    );

    let call = world
        .call(run(&[Step::Ask(write(&"A".repeat(PAGE_BYTES)))]))
        .await;
    assert_eq!(
        call.failure(),
        ContractCallFailure::Refused {
            code: DOCUMENT_GENERATED_PROPERTIES_TOO_LARGE
        }
    );
}
