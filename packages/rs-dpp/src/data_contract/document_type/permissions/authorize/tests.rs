//! The permission decision over a wiki whose `page` type grants by owner, by role and by
//! condition, and a shop whose priced `item` type tests what a replace does to a listing.

use super::*;
use crate::consensus::state::document::document_action_not_permitted_error::DocumentActionRefusal;
use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::permissions::{
    DocumentAction, DocumentPermissions, DocumentTypePermissionsGetters, RoleTarget,
};
use crate::data_contract::document_type::property_constraints::{
    data_with_stored_properties, AggregateRead, DocumentSystemValues, PropertyConstraint,
    StoredVersion,
};
use crate::data_contract::DataContract;
use crate::document::{Document, DocumentV0, DocumentV0Getters};
use crate::tests::fixtures::document_permissions::{
    contract_json, find_by_identity, membership_type, versioned_role,
};
use crate::ProtocolError;
use indexmap::IndexMap;
use platform_value::{Identifier, Value};
use platform_version::version::PlatformVersion;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const CONTRACT_OWNER: [u8; 32] = [8; 32];
const AUTHOR: Identifier = Identifier::new([20; 32]);
const EDITOR: Identifier = Identifier::new([21; 32]);
const MEMBER: Identifier = Identifier::new([22; 32]);
const STRANGER: Identifier = Identifier::new([23; 32]);

/// The roles and the membership types they read, and `documents` beside them.
fn contract(documents: serde_json::Value) -> DataContract {
    let mut schemas = json!({
        "member": membership_type(json!({}), json!({
            "ownerAdds": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] }
        })),
        "editor": membership_type(json!({}), json!({
            "ownerAdds": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] }
        })),
    });
    if let (Some(schemas), serde_json::Value::Object(documents)) =
        (schemas.as_object_mut(), documents)
    {
        schemas.extend(documents);
    }
    let contract = contract_json(
        json!({
            "member": versioned_role(find_by_identity("member")),
            "editors": versioned_role(find_by_identity("editor")),
        }),
        serde_json::Value::Null,
        schemas,
    );
    let value = platform_value::to_value(contract).expect("the contract converts");
    DataContract::from_value(value, true, PlatformVersion::latest())
        .unwrap_or_else(|error| panic!("expected the contract to register: {error}"))
}

/// A wiki page: members create drafts, the author edits and deletes, editors fix the text of a
/// published page, and a rule reads a total.
fn wiki() -> DataContract {
    contract(json!({
        "page": {
            "type": "object",
            "documentsMutable": true,
            "documentsCountable": true,
            "canBeDeleted": true,
            "properties": {
                "title": { "type": "string", "maxLength": 120, "position": 0 },
                "text": { "type": "string", "maxLength": 2000, "position": 1 },
                "status": { "type": "string", "enum": ["draft", "published"], "maxLength": 9, "position": 2 },
                "views": { "type": "integer", "minimum": 0, "maximum": 1000, "position": 3 }
            },
            "required": ["title", "text", "status", "views"],
            "additionalProperties": false,
            "permissions": {
                "membersCreateDrafts": {
                    "roles": "@member",
                    "actions": ["create"],
                    "fields": ["*"],
                    "when": { "equal": ["status", { "const": "draft" }] }
                },
                "authorEdits": { "roles": "$owner", "actions": ["replace"], "fields": ["*"] },
                "authorDeletes": { "roles": "$owner", "actions": ["delete"] },
                "contractOwnerDeletes": { "roles": "$contractOwner", "actions": ["delete"] },
                "editorsFixText": {
                    "roles": "@editors",
                    "actions": ["replace"],
                    "fields": ["text"],
                    "when": { "equal": ["$old.status", { "const": "published" }] }
                },
                "editorsTitleWhileFew": {
                    "roles": "@editors",
                    "actions": ["replace"],
                    "fields": ["title"],
                    "when": { "lessThan": [{ "countOf": ["page"] }, 3] }
                },
                "nobodyDividesByZero": {
                    "roles": "$authenticated",
                    "actions": ["replace"],
                    "fields": ["views"],
                    "when": { "equal": [{ "divide": [100, { "subtract": ["views", "views"] }] }, 1] }
                }
            }
        }
    }))
}

fn page_permissions(contract: &DataContract) -> &DocumentPermissions {
    contract
        .document_types()
        .get("page")
        .expect("the page type")
        .permissions()
        .expect("the page type declares permissions")
}

/// Role holders and totals, counting every read.
#[derive(Default)]
struct Resolver {
    holders: BTreeMap<String, BTreeSet<Identifier>>,
    total: i128,
    role_reads: Vec<String>,
    totals_reads: Vec<(String, TotalsMoment)>,
    /// What the decision said each `when` it judged may look through.
    list_elements_read: Vec<u64>,
}

impl Resolver {
    fn with_members() -> Self {
        Resolver {
            holders: BTreeMap::from([
                ("member".to_string(), BTreeSet::from([MEMBER, EDITOR])),
                ("editors".to_string(), BTreeSet::from([EDITOR])),
            ]),
            ..Default::default()
        }
    }
}

impl SubjectResolver for Resolver {
    type Error = ProtocolError;

    fn holds_role(
        &mut self,
        role_name: &str,
        _role: &RoleTarget,
        _acted_on: &BTreeMap<String, Value>,
        actor_id: Identifier,
        _owner_id: Identifier,
    ) -> Result<bool, Self::Error> {
        self.role_reads.push(role_name.to_string());
        Ok(self
            .holders
            .get(role_name)
            .is_some_and(|holders| holders.contains(&actor_id)))
    }

    fn totals(
        &mut self,
        rule_name: &str,
        condition: &PropertyConstraint,
        moment: TotalsMoment,
    ) -> Result<BTreeMap<AggregateRead, i128>, Self::Error> {
        self.totals_reads.push((rule_name.to_string(), moment));
        Ok(condition
            .aggregate_reads()
            .into_iter()
            .map(|read| (read.clone(), self.total))
            .collect())
    }

    fn list_elements_read(&mut self, elements: u64) -> Result<(), Self::Error> {
        self.list_elements_read.push(elements);
        Ok(())
    }
}

fn properties(entries: &[(&str, Value)]) -> BTreeMap<String, Value> {
    entries
        .iter()
        .map(|(key, value)| (key.to_string(), value.clone()))
        .collect()
}

fn page(status: &str, text: &str) -> BTreeMap<String, Value> {
    properties(&[
        ("title", "Home".into()),
        ("text", text.into()),
        ("status", status.into()),
        ("views", Value::U64(3)),
    ])
}

fn stored_document(owner: Identifier, properties: BTreeMap<String, Value>) -> Document {
    Document::V0(DocumentV0 {
        id: Identifier::new([30; 32]),
        owner_id: owner,
        properties,
        revision: Some(1),
        ..Default::default()
    })
}

/// One decision on the wiki.
struct Case {
    action: DocumentAction,
    actor: Identifier,
    stored: Option<Document>,
    written: Option<BTreeMap<String, Value>>,
    admitted: BTreeSet<String>,
    moderator_fields: BTreeSet<String>,
    barred: bool,
    /// The stored document's creator, where its type records one.
    creator: Option<Identifier>,
    /// The time and heights a replace stamps as `$updatedAt`, `$updatedAtBlockHeight` and
    /// `$updatedAtCoreBlockHeight`, where its type requires them.
    written_stamps: (Option<u64>, Option<u64>, Option<u32>),
}

impl Case {
    fn create(actor: Identifier, written: BTreeMap<String, Value>) -> Self {
        Case {
            action: DocumentAction::Create,
            actor,
            stored: None,
            written: Some(written),
            admitted: BTreeSet::new(),
            moderator_fields: BTreeSet::new(),
            barred: false,
            creator: None,
            written_stamps: (None, None, None),
        }
    }

    fn replace(actor: Identifier, stored: Document, written: BTreeMap<String, Value>) -> Self {
        Case {
            action: DocumentAction::Replace,
            actor,
            stored: Some(stored),
            written: Some(written),
            admitted: BTreeSet::new(),
            moderator_fields: BTreeSet::new(),
            barred: false,
            creator: None,
            written_stamps: (None, None, None),
        }
    }

    fn of_stored(action: DocumentAction, actor: Identifier, stored: Document) -> Self {
        Case {
            action,
            actor,
            stored: Some(stored),
            written: None,
            admitted: BTreeSet::new(),
            moderator_fields: BTreeSet::new(),
            barred: false,
            creator: None,
            written_stamps: (None, None, None),
        }
    }

    fn owner(&self) -> Identifier {
        self.stored
            .as_ref()
            .map_or(self.actor, |stored| stored.owner_id())
    }

    fn change_set(&self) -> Option<ChangeSet> {
        let written = self.written.as_ref()?;
        Some(match &self.stored {
            None => ChangeSet::of_create(written, &BTreeSet::new(), &self.admitted),
            Some(stored) => ChangeSet::of_replace(
                stored.properties(),
                written,
                &BTreeSet::new(),
                &self.admitted,
                self.actor == stored.owner_id(),
                &IndexMap::new(),
            ),
        })
    }

    fn decide(
        &self,
        permissions: &DocumentPermissions,
        resolver: &mut Resolver,
    ) -> AuthorizationDecision {
        let change_set = self.change_set();
        let empty = BTreeMap::new();
        let acted_on = match (&self.stored, &self.written) {
            (_, Some(written)) if self.action == DocumentAction::Create => written,
            (Some(stored), _) => stored.properties(),
            _ => &empty,
        };
        let bare = Value::from(
            self.written
                .clone()
                .or_else(|| {
                    self.stored
                        .as_ref()
                        .map(|stored| stored.properties().clone())
                })
                .unwrap_or_default(),
        );
        let data = match (&self.stored, self.action) {
            (Some(stored), action) if action != DocumentAction::Delete => {
                data_with_stored_properties(bare, Value::from(stored.properties().clone()))
            }
            _ => bare,
        };
        let system = DocumentSystemValues {
            owner_id: Some(self.owner()),
            actor_id: Some(self.actor),
            stored: Some(match &self.stored {
                Some(stored) => StoredVersion::of_document(stored),
                None => StoredVersion::Absent,
            }),
            updated_at: self.written_stamps.0,
            updated_at_block_height: self.written_stamps.1,
            updated_at_core_block_height: self.written_stamps.2,
            ..Default::default()
        };
        let request = AuthorizationRequest {
            action: self.action,
            actor_id: self.actor,
            owner_id: self.owner(),
            creator_id: self.creator,
            contract_owner_id: Identifier::new(CONTRACT_OWNER),
            change_set: change_set.as_ref(),
            moderator_fields: &self.moderator_fields,
            acted_on,
            data: &data,
            system: &system,
            stored: self
                .stored
                .as_ref()
                .filter(|_| self.action == DocumentAction::Replace),
            barred: self.barred,
        };
        permissions
            .authorize(&request, resolver, PlatformVersion::latest())
            .expect("the decision runs")
    }
}

fn permitted_by(rule: &str) -> AuthorizationDecision {
    AuthorizationDecision::Permitted {
        rule: rule.to_string(),
        price: PriceEffect::NotListed,
    }
}

const NOT_PERMITTED: AuthorizationDecision =
    AuthorizationDecision::Refused(DocumentActionRefusal::NotPermitted);
const FIELDS_NOT_GRANTED: AuthorizationDecision =
    AuthorizationDecision::Refused(DocumentActionRefusal::FieldsNotGranted);

/// Who may write what: a member creates a draft and not a published page; the author edits
/// anything of their page; an editor fixes the text of a published page and nothing else, and
/// nothing of a draft; a stranger edits nothing.
#[test]
fn should_decide_each_writer_by_the_rule_that_grants_it() {
    let wiki = wiki();
    let permissions = page_permissions(&wiki);
    let published = stored_document(AUTHOR, page("published", "old"));
    let draft = stored_document(AUTHOR, page("draft", "old"));
    let mut text_fixed = page("published", "fixed");
    let cases = [
        (
            Case::create(MEMBER, page("draft", "new")),
            permitted_by("membersCreateDrafts"),
        ),
        (
            Case::create(MEMBER, page("published", "new")),
            NOT_PERMITTED,
        ),
        (Case::create(STRANGER, page("draft", "new")), NOT_PERMITTED),
        (
            Case::replace(AUTHOR, published.clone(), page("draft", "anything")),
            permitted_by("authorEdits"),
        ),
        (
            Case::replace(EDITOR, published.clone(), text_fixed.clone()),
            permitted_by("editorsFixText"),
        ),
        (
            Case::replace(EDITOR, draft.clone(), page("draft", "fixed")),
            NOT_PERMITTED,
        ),
        (
            Case::replace(STRANGER, published.clone(), text_fixed.clone()),
            NOT_PERMITTED,
        ),
        (
            Case::of_stored(DocumentAction::Delete, AUTHOR, published.clone()),
            permitted_by("authorDeletes"),
        ),
        (
            Case::of_stored(DocumentAction::Delete, EDITOR, published.clone()),
            NOT_PERMITTED,
        ),
        (
            Case::of_stored(
                DocumentAction::Delete,
                Identifier::new(CONTRACT_OWNER),
                published.clone(),
            ),
            permitted_by("contractOwnerDeletes"),
        ),
    ];
    for (index, (case, expected)) in cases.into_iter().enumerate() {
        assert_eq!(
            case.decide(permissions, &mut Resolver::with_members()),
            expected,
            "case {index}"
        );
    }
    // Two rules never combine: an editor holds one rule covering the text and another
    // covering the title, but none covering both, which only the author's covers
    text_fixed.insert("title".to_string(), "Away".into());
    assert_eq!(
        Case::replace(EDITOR, published, text_fixed)
            .decide(permissions, &mut Resolver::with_members()),
        NOT_PERMITTED
    );
}

/// A write only rules naming subjects read without state cover is refused without a read,
/// one no rule's fields cover before any (see the moderator fields below), and an owner's is
/// decided in the first pass, without resolving a role, though a role rule sorts before it.
#[test]
fn should_read_nothing_it_does_not_need() {
    let wiki = wiki();
    let permissions = page_permissions(&wiki);
    let published = stored_document(AUTHOR, page("published", "old"));

    // Only `authorEdits` covers a change of the title, the text and the views
    let mut resolver = Resolver::with_members();
    let mut retitled_and_rewritten = page("published", "fixed");
    retitled_and_rewritten.insert("title".to_string(), "Away".into());
    retitled_and_rewritten.insert("views".to_string(), Value::U64(4));
    assert_eq!(
        Case::replace(EDITOR, published.clone(), retitled_and_rewritten)
            .decide(permissions, &mut resolver),
        NOT_PERMITTED
    );
    assert!(resolver.role_reads.is_empty() && resolver.totals_reads.is_empty());

    // The author is permitted by `authorEdits`, which reads no role
    let mut resolver = Resolver::with_members();
    assert_eq!(
        Case::replace(AUTHOR, published, page("published", "fixed"))
            .decide(permissions, &mut resolver),
        permitted_by("authorEdits")
    );
    assert!(resolver.role_reads.is_empty());
}

/// The rules that may decide are the ones a decision may read for: covering what the write
/// changes, and naming a role or a subject that may be the actor. An owner who is not known
/// may be anyone, and none decides a write no rule covers or one that is moderation's own.
#[test]
fn should_select_the_rules_that_may_decide_without_reads() {
    let wiki = wiki();
    let permissions = page_permissions(&wiki);
    let latest = PlatformVersion::latest();
    let none = BTreeSet::new();
    let empty = BTreeMap::new();
    let system = DocumentSystemValues::default();
    let deciding = |action, actor_id, owner_known, change_set: Option<&ChangeSet>| {
        permissions
            .rules_that_may_decide(
                &AuthorizationRequest {
                    action,
                    actor_id,
                    owner_id: AUTHOR,
                    creator_id: None,
                    contract_owner_id: wiki.owner_id(),
                    change_set,
                    moderator_fields: &none,
                    acted_on: &empty,
                    data: &Value::Null,
                    system: &system,
                    stored: None,
                    barred: false,
                },
                owner_known,
                latest,
            )
            .expect("the selection")
            .into_iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>()
    };
    let changing = |fields: &[&str]| ChangeSet {
        fields: fields.iter().map(|field| field.to_string()).collect(),
        moderator_fields_only: false,
    };
    let text = changing(&["text"]);
    assert_eq!(
        deciding(DocumentAction::Replace, AUTHOR, true, Some(&text)),
        vec!["authorEdits", "editorsFixText"]
    );
    assert_eq!(
        deciding(DocumentAction::Replace, STRANGER, true, Some(&text)),
        vec!["editorsFixText"]
    );
    assert_eq!(
        deciding(
            DocumentAction::Replace,
            STRANGER,
            true,
            Some(&changing(&["views"]))
        ),
        vec!["nobodyDividesByZero"]
    );
    assert!(deciding(
        DocumentAction::Replace,
        STRANGER,
        true,
        Some(&changing(&["text", "views"]))
    )
    .is_empty());
    let moderation = ChangeSet {
        fields: BTreeSet::new(),
        moderator_fields_only: true,
    };
    assert!(deciding(DocumentAction::Replace, AUTHOR, true, Some(&moderation)).is_empty());
    assert!(deciding(DocumentAction::Delete, STRANGER, true, None).is_empty());
    assert_eq!(
        deciding(DocumentAction::Delete, STRANGER, false, None),
        vec!["authorDeletes"]
    );
}

/// A decision tells its resolver, before it judges a `when`, the list elements the `contains`
/// conditions of that `when` may look through in the document acted on, which the caller
/// charges: every `contains` counts, the second here although the first decides. A rule
/// whose role the actor does not hold has its `when` not judged, and nothing is told.
#[test]
fn should_tell_the_list_elements_a_when_may_look_through() {
    let board = contract(json!({
        "note": {
            "type": "object",
            "documentsMutable": true,
            "properties": {
                "text": { "type": "string", "maxLength": 100, "position": 0 },
                "tags": {
                    "type": "array",
                    "maxItems": 8,
                    "items": { "type": "string", "maxLength": 10 },
                    "position": 1
                }
            },
            "required": ["text", "tags"],
            "additionalProperties": false,
            "permissions": {
                "membersCreateOpenNotes": {
                    "roles": "@member",
                    "actions": ["create"],
                    "fields": ["*"],
                    "when": {
                        "anyOf": [
                            { "contains": ["tags", { "const": "open" }] },
                            { "contains": ["tags", { "const": "public" }] }
                        ]
                    }
                }
            }
        }
    }));
    let permissions = board
        .document_types()
        .get("note")
        .expect("the note type")
        .permissions()
        .expect("the note type declares permissions");
    let note = |tags: &[&str]| {
        properties(&[
            ("text", "Hello".into()),
            (
                "tags",
                Value::Array(tags.iter().map(|tag| Value::from(*tag)).collect()),
            ),
        ])
    };

    let mut resolver = Resolver::with_members();
    assert_eq!(
        Case::create(MEMBER, note(&["open", "new", "short"])).decide(permissions, &mut resolver),
        permitted_by("membersCreateOpenNotes")
    );
    assert_eq!(resolver.list_elements_read, vec![6]);

    // Refused by the `when`: told all the same, since it was judged
    let mut resolver = Resolver::with_members();
    assert_eq!(
        Case::create(MEMBER, note(&["closed"])).decide(permissions, &mut resolver),
        NOT_PERMITTED
    );
    assert_eq!(resolver.list_elements_read, vec![2]);

    // Not a member: the `when` is not judged
    let mut resolver = Resolver::with_members();
    assert_eq!(
        Case::create(STRANGER, note(&["open"])).decide(permissions, &mut resolver),
        NOT_PERMITTED
    );
    assert_eq!(resolver.list_elements_read, Vec::<u64>::new());
}

/// A role two candidate rules name is resolved once per decision, and a `when` reading a total
/// asks for it as it will be after the write.
#[test]
fn should_resolve_each_role_once_and_read_totals_after_the_write() {
    let wiki = wiki();
    let permissions = page_permissions(&wiki);
    let published = stored_document(AUTHOR, page("published", "old"));
    let mut retitled = page("published", "old");
    retitled.insert("title".to_string(), "Away".into());

    // A stranger is refused after one read of `editors`, for both rules naming it
    let mut resolver = Resolver::with_members();
    assert_eq!(
        Case::replace(STRANGER, published.clone(), retitled.clone())
            .decide(permissions, &mut resolver),
        NOT_PERMITTED
    );
    assert_eq!(resolver.role_reads, ["editors"]);

    let mut resolver = Resolver::with_members();
    resolver.total = 2;
    assert_eq!(
        Case::replace(EDITOR, published.clone(), retitled.clone())
            .decide(permissions, &mut resolver),
        permitted_by("editorsTitleWhileFew")
    );
    assert_eq!(
        resolver.totals_reads,
        [(
            "editorsTitleWhileFew".to_string(),
            TotalsMoment::AfterTheAction
        )]
    );
    let mut resolver = Resolver::with_members();
    resolver.total = 3;
    assert_eq!(
        Case::replace(EDITOR, published, retitled).decide(permissions, &mut resolver),
        NOT_PERMITTED
    );
}

/// A `when` that faults (here a division by zero) does not match: the write is refused, and
/// the fault never becomes an error.
#[test]
fn should_refuse_by_a_when_that_faults() {
    let wiki = wiki();
    let permissions = page_permissions(&wiki);
    let mut viewed = page("draft", "old");
    viewed.insert("views".to_string(), Value::U64(4));
    assert_eq!(
        Case::replace(
            STRANGER,
            stored_document(AUTHOR, page("draft", "old")),
            viewed
        )
        .decide(permissions, &mut Resolver::with_members()),
        NOT_PERMITTED
    );
}

/// An empty create and a replace changing nothing still need a rule granting them, which any
/// `fields` covers.
#[test]
fn should_judge_a_write_that_changes_nothing() {
    let wiki = wiki();
    let permissions = page_permissions(&wiki);
    let published = stored_document(AUTHOR, page("published", "old"));
    assert_eq!(
        Case::replace(EDITOR, published.clone(), page("published", "old"))
            .decide(permissions, &mut Resolver::with_members()),
        permitted_by("editorsFixText")
    );
    assert_eq!(
        Case::replace(STRANGER, published, page("published", "old"))
            .decide(permissions, &mut Resolver::with_members()),
        NOT_PERMITTED
    );
    assert_eq!(
        Case::create(STRANGER, BTreeMap::new()).decide(permissions, &mut Resolver::with_members()),
        NOT_PERMITTED
    );
}

/// An owner who moderates, changing only what its moderation admitted, writes as a moderator:
/// no rule is consulted. Anyone else's change of those properties, which the type keeps for its
/// moderators, is covered by no rule, `["*"]` included, and is refused before any read.
#[test]
fn should_leave_an_owners_moderator_only_change_to_moderation() {
    let wiki = wiki();
    let permissions = page_permissions(&wiki);
    let published = stored_document(AUTHOR, page("published", "old"));
    let mut admitted_change = Case::replace(AUTHOR, published.clone(), page("draft", "old"));
    admitted_change.admitted = BTreeSet::from(["status".to_string()]);
    let mut resolver = Resolver::with_members();
    assert_eq!(
        admitted_change.decide(permissions, &mut resolver),
        AuthorizationDecision::ModeratorFieldsOnly {
            price: PriceEffect::NotListed
        }
    );
    assert!(resolver.role_reads.is_empty());

    let mut by_an_editor = Case::replace(EDITOR, published, page("draft", "old"));
    by_an_editor.admitted = BTreeSet::from(["status".to_string()]);
    by_an_editor.moderator_fields = BTreeSet::from(["status".to_string()]);
    let mut resolver = Resolver::with_members();
    assert_eq!(
        by_an_editor.decide(permissions, &mut resolver),
        FIELDS_NOT_GRANTED
    );
    assert!(resolver.role_reads.is_empty());
}

/// An actor moderation lets through under a bar goes on only for its own document, and even
/// the owner then needs a rule.
#[test]
fn should_hold_a_barred_actor_to_its_own_document() {
    let wiki = wiki();
    let permissions = page_permissions(&wiki);
    let published = stored_document(AUTHOR, page("published", "old"));
    let mut editor_barred = Case::replace(EDITOR, published.clone(), page("published", "fixed"));
    editor_barred.barred = true;
    assert_eq!(
        editor_barred.decide(permissions, &mut Resolver::with_members()),
        AuthorizationDecision::Barred
    );
    let mut author_barred = Case::of_stored(DocumentAction::Delete, AUTHOR, published);
    author_barred.barred = true;
    assert_eq!(
        author_barred.decide(permissions, &mut Resolver::with_members()),
        permitted_by("authorDeletes")
    );
}

/// The read-free refusal: what no candidate could permit, whatever every role and `when`
/// said. A role may be held; `$owner` may name anyone where the owner is not known yet.
#[test]
fn should_refuse_before_reads_only_what_no_rule_could_permit() {
    let wiki = wiki();
    let permissions = page_permissions(&wiki);
    let published = stored_document(AUTHOR, page("published", "old"));
    let refusal = |case: &Case, owner_known: bool| {
        let change_set = case.change_set();
        let empty = BTreeMap::new();
        let moderator_fields = BTreeSet::new();
        let data = Value::Null;
        let system = DocumentSystemValues::default();
        let request = AuthorizationRequest {
            action: case.action,
            actor_id: case.actor,
            owner_id: case.owner(),
            creator_id: None,
            contract_owner_id: Identifier::new(CONTRACT_OWNER),
            change_set: change_set.as_ref(),
            moderator_fields: &moderator_fields,
            acted_on: &empty,
            data: &data,
            system: &system,
            stored: None,
            barred: false,
        };
        permissions
            .refusal_before_reads(&request, owner_known, PlatformVersion::latest())
            .expect("the decision runs")
    };
    // Anyone may hold `@member`, and a create's `when` is not judged here
    assert_eq!(
        refusal(&Case::create(STRANGER, page("published", "new")), true),
        None
    );
    // A stranger's title change: only `$owner` and `@editors` grant a replace of the title
    let mut retitled = page("published", "old");
    retitled.insert("title".to_string(), "Away".into());
    assert_eq!(
        refusal(&Case::replace(STRANGER, published.clone(), retitled), true),
        None,
        "`editorsTitleWhileFew` names a role the stranger may hold"
    );
    let mut rewritten = page("draft", "fixed");
    rewritten.insert("title".to_string(), "Away".into());
    assert_eq!(
        refusal(&Case::replace(STRANGER, published.clone(), rewritten), true),
        Some(DocumentActionRefusal::NotPermitted),
        "only `authorEdits` covers the change, and it names the owner alone"
    );
    let mut viewed_and_retitled = page("published", "old");
    viewed_and_retitled.insert("views".to_string(), Value::U64(4));
    viewed_and_retitled.insert("title".to_string(), "Away".into());
    assert_eq!(
        refusal(
            &Case::replace(STRANGER, published.clone(), viewed_and_retitled),
            true
        ),
        Some(DocumentActionRefusal::NotPermitted)
    );
    // A delete built without its document: `$owner` may name the stranger
    let delete = Case::of_stored(DocumentAction::Delete, STRANGER, published.clone());
    assert_eq!(refusal(&delete, false), None);
    assert_eq!(
        refusal(&delete, true),
        Some(DocumentActionRefusal::NotPermitted)
    );
    // No rule grants an erase or a transfer at all
    for action in [DocumentAction::Erase, DocumentAction::Transfer] {
        assert_eq!(
            refusal(&Case::of_stored(action, AUTHOR, published.clone()), false),
            Some(DocumentActionRefusal::NotPermitted),
            "{action}"
        );
    }
}

/// A keepsake its creator and the contract owner may discard.
fn keepsakes() -> DataContract {
    contract(json!({
        "keepsake": {
            "type": "object",
            "documentsMutable": true,
            "canBeDeleted": true,
            "properties": {
                "name": { "type": "string", "maxLength": 50, "position": 0 }
            },
            "required": ["name"],
            "additionalProperties": false,
            "permissions": {
                "creatorDiscards": { "roles": "$creator", "actions": ["delete"] },
                "contractOwnerDiscards": { "roles": "$contractOwner", "actions": ["delete"] }
            }
        }
    }))
}

/// `$creator` names the document's creator, read without state, and its owner where no creator
/// is recorded: a keepsake the author made and the editor now owns is the author's to discard,
/// not the editor's, in the decision and in the refusal before reads, which can not tell who
/// either is before the document is read. The contract owner is named by its own subject.
#[test]
fn should_name_the_creator_and_not_the_owner_by_creator() {
    let contract = keepsakes();
    let permissions = contract
        .document_types()
        .get("keepsake")
        .expect("the keepsake type")
        .permissions()
        .expect("permissions");
    let handed_on = stored_document(EDITOR, properties(&[("name", "Ring".into())]));
    let discard = |actor: Identifier, creator: Option<Identifier>| {
        let mut case = Case::of_stored(DocumentAction::Delete, actor, handed_on.clone());
        case.creator = creator;
        case
    };
    let refusal = |case: &Case, owner_known: bool| {
        let empty = BTreeMap::new();
        let moderator_fields = BTreeSet::new();
        let data = Value::Null;
        let system = DocumentSystemValues::default();
        let request = AuthorizationRequest {
            action: case.action,
            actor_id: case.actor,
            owner_id: case.owner(),
            creator_id: case.creator,
            contract_owner_id: Identifier::new(CONTRACT_OWNER),
            change_set: None,
            moderator_fields: &moderator_fields,
            acted_on: &empty,
            data: &data,
            system: &system,
            stored: None,
            barred: false,
        };
        permissions
            .refusal_before_reads(&request, owner_known, PlatformVersion::latest())
            .expect("the decision runs")
    };

    let cases = [
        (
            AUTHOR,
            Some(AUTHOR),
            true,
            "the creator, who no longer owns it",
        ),
        (
            EDITOR,
            Some(AUTHOR),
            false,
            "the owner, who did not create it",
        ),
        (
            EDITOR,
            None,
            true,
            "the owner, where no creator is recorded",
        ),
        (
            AUTHOR,
            None,
            false,
            "no creator recorded, and not the owner",
        ),
    ];
    for (actor, creator, permitted, because) in cases {
        let case = discard(actor, creator);
        let mut resolver = Resolver::with_members();
        assert_eq!(
            case.decide(permissions, &mut resolver),
            if permitted {
                permitted_by("creatorDiscards")
            } else {
                NOT_PERMITTED
            },
            "{because}"
        );
        assert!(resolver.role_reads.is_empty(), "{because}: no role read");
        assert_eq!(
            refusal(&case, true),
            (!permitted).then_some(DocumentActionRefusal::NotPermitted),
            "{because}, before reads"
        );
        assert_eq!(
            refusal(&case, false),
            None,
            "{because}: the creator may be anyone before the document is read"
        );
    }

    let by_the_contract_owner = discard(Identifier::new(CONTRACT_OWNER), Some(AUTHOR));
    assert_eq!(
        by_the_contract_owner.decide(permissions, &mut Resolver::with_members()),
        permitted_by("contractOwnerDiscards")
    );
    assert_eq!(
        refusal(&by_the_contract_owner, true),
        None,
        "the contract owner is named before any read"
    );
}

/// A replace an owner who moderates makes of nothing but what its moderation admitted is
/// moderation's write, and still judged for the listing: it drops the price only where the
/// owner may reprice the stored item, and keeps it otherwise.
#[test]
fn should_judge_the_listing_of_an_owners_moderator_only_change() {
    let listed = stored_document(AUTHOR, item(false, "a", Some(500)));
    let annotated = |contract: &DataContract| {
        let permissions = contract
            .document_types()
            .get("item")
            .expect("the item type")
            .permissions()
            .expect("permissions");
        let mut case = Case::replace(AUTHOR, listed.clone(), item(false, "b", None));
        case.admitted = BTreeSet::from(["notes".to_string()]);
        case.decide(permissions, &mut Resolver::with_members())
    };
    assert_eq!(
        annotated(&shop(serde_json::Value::Null)),
        AuthorizationDecision::ModeratorFieldsOnly {
            price: PriceEffect::Kept
        },
        "no rule lets the owner reprice: the listing stays"
    );
    assert_eq!(
        annotated(&shop(
            json!({ "roles": "$owner", "actions": ["update_price"] })
        )),
        AuthorizationDecision::ModeratorFieldsOnly {
            price: PriceEffect::Dropped
        },
        "ownerPrices lets the owner reprice: the replace ends the listing"
    );
}

/// A priced item: its owner edits, a curator edits its notes, and the owner reprices it only
/// while it is not flagged.
fn shop(price_rule: serde_json::Value) -> DataContract {
    contract(json!({ "item": shop_item(price_rule) }))
}

/// The schema of [`shop`]'s item.
fn shop_item(price_rule: serde_json::Value) -> serde_json::Value {
    let mut item = json!({
        "type": "object",
        "documentsMutable": true,
        "documentsCountable": true,
        "canBeDeleted": true,
        "tradeMode": 1,
        "properties": {
            "name": { "type": "string", "maxLength": 50, "position": 0 },
            "notes": { "type": "string", "maxLength": 50, "position": 1 },
            "flagged": { "type": "boolean", "position": 2 }
        },
        "required": ["name", "notes", "flagged"],
        "additionalProperties": false,
        "permissions": {
            "ownerEdits": { "roles": "$owner", "actions": ["replace"], "fields": ["*"] },
            "editorsAnnotate": { "roles": "@editors", "actions": ["replace"], "fields": ["notes"] },
            "anyoneBuys": { "roles": "$authenticated", "actions": ["purchase"] }
        }
    });
    if !price_rule.is_null() {
        item["permissions"]["ownerPrices"] = price_rule;
    }
    item
}

fn item(flagged: bool, notes: &str, price: Option<u64>) -> BTreeMap<String, Value> {
    let mut item = properties(&[
        ("name", "Lamp".into()),
        ("notes", notes.into()),
        ("flagged", Value::Bool(flagged)),
    ]);
    if let Some(price) = price {
        item.insert("$price".to_string(), Value::U64(price));
    }
    item
}

fn price_effect(contract: &DataContract, case: Case, resolver: &mut Resolver) -> PriceEffect {
    let permissions = contract
        .document_types()
        .get("item")
        .expect("the item type")
        .permissions()
        .expect("permissions");
    match case.decide(permissions, resolver) {
        AuthorizationDecision::Permitted { price, .. } => price,
        other => panic!("expected the replace to be permitted, got {other:?}"),
    }
}

/// A replace of a listed item drops the price only when an `update_price` decision on the
/// stored item, by the same actor, permits; it keeps it otherwise. The second decision reads
/// the stored item, never the replace's: a replace cannot qualify itself for delisting.
#[test]
fn should_keep_a_listing_unless_the_actor_may_reprice_the_stored_item() {
    let unconditional = json!({ "roles": "$owner", "actions": ["update_price"] });
    let while_unflagged = json!({
        "roles": "$owner",
        "actions": ["update_price"],
        "when": { "equal": ["flagged", 0] }
    });
    let listed = stored_document(AUTHOR, item(false, "a", Some(500)));
    let listed_flagged = stored_document(AUTHOR, item(true, "a", Some(500)));

    let shop_with = shop(unconditional);
    assert_eq!(
        price_effect(
            &shop_with,
            Case::replace(AUTHOR, listed.clone(), item(false, "b", None)),
            &mut Resolver::with_members()
        ),
        PriceEffect::Dropped
    );
    // A grantee without a price grant edits, and the listing stays
    assert_eq!(
        price_effect(
            &shop_with,
            Case::replace(EDITOR, listed.clone(), item(false, "b", None)),
            &mut Resolver::with_members()
        ),
        PriceEffect::Kept
    );
    // Not listed: nothing to decide
    let mut resolver = Resolver::with_members();
    assert_eq!(
        price_effect(
            &shop_with,
            Case::replace(
                AUTHOR,
                stored_document(AUTHOR, item(false, "a", None)),
                item(false, "b", None)
            ),
            &mut resolver
        ),
        PriceEffect::NotListed
    );
    // No price rule: the owner keeps the listing on every replace
    assert_eq!(
        price_effect(
            &shop(serde_json::Value::Null),
            Case::replace(AUTHOR, listed.clone(), item(false, "b", None)),
            &mut Resolver::with_members()
        ),
        PriceEffect::Kept
    );
    // The price rule reads the stored item: flagged there, the replace unflagging it keeps
    // the listing; unflagged there, the replace flagging it drops it
    let shop_conditional = shop(while_unflagged);
    assert_eq!(
        price_effect(
            &shop_conditional,
            Case::replace(AUTHOR, listed_flagged, item(false, "b", None)),
            &mut Resolver::with_members()
        ),
        PriceEffect::Kept
    );
    assert_eq!(
        price_effect(
            &shop_conditional,
            Case::replace(AUTHOR, listed, item(true, "b", None)),
            &mut Resolver::with_members()
        ),
        PriceEffect::Dropped
    );
}

/// The `update_price` a replace of a listed item stands for writes what a price update sent in
/// its place would: the next revision, and the update time and heights the replace stamps. Its
/// rule reads them as `$revision`, `$updatedAt` and its heights, and the stored item's through
/// `$old.`, so a grant that has run out at the price update's revision, time or height keeps
/// the listing.
#[test]
fn should_judge_a_listing_by_the_revision_and_height_a_price_update_would_write() {
    let shop_repricing_when = |when: serde_json::Value| {
        let mut item =
            shop_item(json!({ "roles": "$owner", "actions": ["update_price"], "when": when }));
        let required = item["required"]
            .as_array_mut()
            .expect("the item's required properties");
        for stamp in [
            "$updatedAt",
            "$updatedAtBlockHeight",
            "$updatedAtCoreBlockHeight",
        ] {
            required.push(json!(stamp));
        }
        contract(json!({ "item": item }))
    };
    let listed = stored_document(AUTHOR, item(false, "a", Some(500)));
    let replace = || {
        let mut replace = Case::replace(AUTHOR, listed.clone(), item(false, "b", None));
        replace.written_stamps = (Some(1_000), Some(10), Some(20));
        replace
    };
    for (when, effect) in [
        (
            json!({ "lessThanOrEqual": ["$revision", 1] }),
            PriceEffect::Kept,
        ),
        (json!({ "equal": ["$revision", 2] }), PriceEffect::Dropped),
        (
            json!({ "equal": ["$old.$revision", 1] }),
            PriceEffect::Dropped,
        ),
        (
            json!({ "lessThan": ["$updatedAtBlockHeight", 10] }),
            PriceEffect::Kept,
        ),
        (
            json!({ "equal": ["$updatedAtBlockHeight", 10] }),
            PriceEffect::Dropped,
        ),
        (
            json!({ "lessThan": ["$updatedAt", 1_000] }),
            PriceEffect::Kept,
        ),
        (
            json!({ "equal": ["$updatedAt", 1_000] }),
            PriceEffect::Dropped,
        ),
        (
            json!({ "lessThan": ["$updatedAtCoreBlockHeight", 20] }),
            PriceEffect::Kept,
        ),
        (
            json!({ "equal": ["$updatedAtCoreBlockHeight", 20] }),
            PriceEffect::Dropped,
        ),
    ] {
        assert_eq!(
            price_effect(
                &shop_repricing_when(when.clone()),
                replace(),
                &mut Resolver::with_members()
            ),
            effect,
            "{when}"
        );
    }
}

/// The second decision on a listing reads the totals before the replace, apart from the
/// replace's own, and shares the roles the first resolved.
#[test]
fn should_read_the_listings_totals_before_the_replace() {
    let reprice_while_few = json!({
        "roles": ["$owner", "@editors"],
        "actions": ["update_price"],
        "when": { "lessThan": [{ "countOf": ["item"] }, 3] }
    });
    let contract = shop(reprice_while_few);
    let listed = stored_document(AUTHOR, item(false, "a", Some(500)));
    let mut resolver = Resolver::with_members();
    resolver.total = 1;
    assert_eq!(
        price_effect(
            &contract,
            Case::replace(EDITOR, listed, item(false, "b", None)),
            &mut resolver
        ),
        PriceEffect::Dropped
    );
    assert_eq!(
        resolver.totals_reads,
        [("ownerPrices".to_string(), TotalsMoment::BeforeTheReplace)]
    );
    assert_eq!(resolver.role_reads, ["editors"]);
}

/// Renaming rules never changes a decision, only which rule is named.
#[test]
fn should_decide_alike_whatever_the_rules_are_named() {
    let wiki = wiki();
    let renamed_permissions = {
        let mut permissions = page_permissions(&wiki).clone();
        permissions.rules = permissions
            .rules
            .into_iter()
            .map(|(name, rule)| (format!("z{name}"), rule))
            .collect();
        permissions
    };
    let published = stored_document(AUTHOR, page("published", "old"));
    for case in [
        Case::replace(EDITOR, published.clone(), page("published", "fixed")),
        Case::replace(STRANGER, published.clone(), page("published", "fixed")),
        Case::of_stored(DocumentAction::Delete, AUTHOR, published),
    ] {
        let original = case.decide(page_permissions(&wiki), &mut Resolver::with_members());
        let renamed = case.decide(&renamed_permissions, &mut Resolver::with_members());
        match (original, renamed) {
            (
                AuthorizationDecision::Permitted { rule, .. },
                AuthorizationDecision::Permitted { rule: renamed, .. },
            ) => assert_eq!(format!("z{rule}"), renamed),
            (original, renamed) => assert_eq!(original, renamed),
        }
    }
}

/// The rules that stand for a type's shortcuts decide as the shortcuts do, permit or refuse,
/// for every writer and action: implicit owner-only access (the owner replaces, deletes,
/// transfers and reprices; anyone creates and buys), and the create rule of each
/// `creationRestrictionMode` (anyone, the contract owner, nobody).
#[test]
fn should_decide_as_the_shortcuts_their_rules_stand_for() {
    let owner_only_rules = json!({
        "ownerEdits":     { "roles": "$owner", "actions": ["replace"], "fields": ["*"] },
        "ownerDeletes":   { "roles": "$owner", "actions": ["delete"] },
        "ownerTransfers": { "roles": "$owner", "actions": ["transfer"] },
        "ownerPrices":    { "roles": "$owner", "actions": ["update_price"] },
        "anyoneBuys":     { "roles": "$authenticated", "actions": ["purchase"] }
    });
    let contract_owner = Identifier::new(CONTRACT_OWNER);
    for (mode, create_rule) in [
        (
            0,
            Some(json!({ "roles": "$authenticated", "actions": ["create"], "fields": ["*"] })),
        ),
        (
            1,
            Some(json!({ "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] })),
        ),
        (2, None),
    ] {
        let mut rules = owner_only_rules.clone();
        if let Some(create_rule) = create_rule {
            rules["anyoneCreates"] = create_rule;
        }
        let shop = contract(json!({
            "thing": {
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "transferable": 1,
                "tradeMode": 1,
                "properties": { "name": { "type": "string", "maxLength": 50, "position": 0 } },
                "required": ["name"],
                "additionalProperties": false,
                "permissions": rules
            }
        }));
        let permissions = shop
            .document_types()
            .get("thing")
            .expect("the thing type")
            .permissions()
            .expect("permissions");
        let thing = properties(&[("name", "Lamp".into())]);
        let stored = stored_document(AUTHOR, thing.clone());
        for writer in [AUTHOR, STRANGER, contract_owner] {
            let shortcut_permits = |action: DocumentAction| match action {
                DocumentAction::Create => match mode {
                    0 => true,
                    1 => writer == contract_owner,
                    _ => false,
                },
                DocumentAction::Purchase => true,
                _ => writer == AUTHOR,
            };
            for action in [
                DocumentAction::Create,
                DocumentAction::Replace,
                DocumentAction::Delete,
                DocumentAction::Transfer,
                DocumentAction::UpdatePrice,
                DocumentAction::Purchase,
            ] {
                let case = match action {
                    DocumentAction::Create => Case::create(writer, thing.clone()),
                    DocumentAction::Replace => Case::replace(
                        writer,
                        stored.clone(),
                        properties(&[("name", "Desk".into())]),
                    ),
                    action => Case::of_stored(action, writer, stored.clone()),
                };
                let permitted = matches!(
                    case.decide(permissions, &mut Resolver::default()),
                    AuthorizationDecision::Permitted { .. }
                );
                assert_eq!(
                    permitted,
                    shortcut_permits(action),
                    "mode {mode}, {action} by {writer}"
                );
            }
        }
    }
}

/// A change set leaves out the top-level properties a type declares `generatedFrom` on, those
/// generated from a nested param included, and never a nested generated property: its params
/// sit inside the object holding it, whose change a rule covers.
#[test]
fn should_leave_out_the_top_level_generated_properties_of_a_type() {
    let generated = |param: &str, position: u64| {
        json!({
            "type": "string",
            "maxLength": 32,
            "position": position,
            "generatedFrom": { "function": "sys.stringTransformations.lowercase", "params": [param] }
        })
    };
    let value = platform_value::to_value(contract_json(
        json!({}),
        serde_json::Value::Null,
        json!({
            "handle": {
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "properties": {
                    "label": { "type": "string", "maxLength": 32, "position": 0 },
                    "normalizedLabel": generated("label", 1),
                    "profile": {
                        "type": "object",
                        "position": 2,
                        "properties": {
                            "display": { "type": "string", "maxLength": 32, "position": 0 },
                            "normalizedDisplay": generated("profile.display", 1)
                        },
                        "additionalProperties": false
                    },
                    "slug": generated("profile.display", 3)
                },
                "required": ["label"],
                "additionalProperties": false,
                "permissions": {
                    "anyoneWrites": { "roles": "$authenticated", "actions": ["create"], "fields": ["label", "profile"] }
                }
            }
        }),
    ))
    .expect("the contract converts");
    let contract = DataContract::from_value(value, true, PlatformVersion::latest())
        .expect("the contract registers");
    let handle = contract
        .document_type_for_name("handle")
        .expect("the handle type");
    assert_eq!(
        ChangeSet::generated_exclusions(handle),
        BTreeSet::from(["normalizedLabel".to_string(), "slug".to_string()])
    );
}

/// What a write changes, as a decision judges it: by value, a removed property counting, never
/// a `$`-key or a property a `generatedFrom` function filled in; what moderation admitted only
/// for the owner, whose change of nothing else is moderation's own.
#[test]
fn should_take_the_change_set_by_value() {
    let fields = |names: &[&str]| -> BTreeSet<String> {
        names.iter().map(|name| name.to_string()).collect()
    };
    let stored = properties(&[
        ("title", "Home".into()),
        ("views", Value::U64(3)),
        ("slug", "home".into()),
        ("status", "draft".into()),
        ("note", "kept".into()),
    ]);
    let written = properties(&[
        ("title", "Home".into()),
        ("views", Value::I64(3)),
        ("slug", "away".into()),
        ("status", "published".into()),
        ("secret", "transient".into()),
        ("$price", Value::U64(5)),
    ]);
    let filled = fields(&["slug"]);
    let admitted = fields(&["status"]);
    let by_owner = ChangeSet::of_replace(
        &stored,
        &written,
        &filled,
        &admitted,
        true,
        &IndexMap::new(),
    );
    assert_eq!(by_owner.fields, fields(&["note", "secret"]));
    assert!(!by_owner.moderator_fields_only);
    let by_another = ChangeSet::of_replace(
        &stored,
        &written,
        &filled,
        &admitted,
        false,
        &IndexMap::new(),
    );
    assert_eq!(by_another.fields, fields(&["note", "secret", "status"]));

    let only_status = properties(&[
        ("title", "Home".into()),
        ("views", Value::U64(3)),
        ("slug", "home".into()),
        ("status", "published".into()),
        ("note", "kept".into()),
    ]);
    let moderated = ChangeSet::of_replace(
        &stored,
        &only_status,
        &filled,
        &admitted,
        true,
        &IndexMap::new(),
    );
    assert!(moderated.fields.is_empty() && moderated.moderator_fields_only);
    let nothing =
        ChangeSet::of_replace(&stored, &stored, &filled, &admitted, true, &IndexMap::new());
    assert!(nothing.fields.is_empty() && !nothing.moderator_fields_only);

    let created = ChangeSet::of_create(&written, &filled, &admitted);
    assert_eq!(created.fields, fields(&["secret", "title", "views"]));
    assert!(!created.moderator_fields_only);
}

/// A replace changes a property when what the document stores for it changes: an integer a
/// `number` stores as the same float, and a byte array in either of its forms, change nothing,
/// nested in an object too, while a negative zero is stored apart from zero.
#[test]
fn should_compare_a_replace_by_what_the_document_stores() {
    let contract = contract(json!({
        "reading": {
            "type": "object",
            "documentsMutable": true,
            "properties": {
                "amount": { "type": "number", "position": 0 },
                "offset": { "type": "number", "position": 1 },
                "digest": { "type": "array", "byteArray": true, "maxItems": 32, "position": 2 },
                "meta": {
                    "type": "object",
                    "position": 3,
                    "properties": { "level": { "type": "number", "position": 0 } },
                    "required": ["level"],
                    "additionalProperties": false
                }
            },
            "required": ["amount", "offset", "digest", "meta"],
            "additionalProperties": false,
            "permissions": {
                "authorEdits": { "roles": "$owner", "actions": ["replace"], "fields": ["*"] }
            }
        }
    }));
    let reading = contract
        .document_type_for_name("reading")
        .expect("the reading type");
    let declared = reading.properties();
    let level = |value: Value| Value::Map(vec![(Value::Text("level".to_string()), value)]);
    let stored = properties(&[
        ("amount", Value::Float(5.0)),
        ("offset", Value::Float(0.0)),
        ("digest", Value::Bytes(vec![1, 2, 3])),
        ("meta", level(Value::Float(2.0))),
    ]);
    let written = properties(&[
        ("amount", Value::U64(5)),
        ("offset", Value::Float(-0.0)),
        (
            "digest",
            Value::Array(vec![Value::U8(1), Value::U8(2), Value::U8(3)]),
        ),
        ("meta", level(Value::U64(2))),
    ]);
    let changed = ChangeSet::of_replace(
        &stored,
        &written,
        &BTreeSet::new(),
        &BTreeSet::new(),
        false,
        declared,
    );
    assert_eq!(
        changed.fields,
        BTreeSet::from(["offset".to_string()]),
        "only the sign of the zero changes what is stored"
    );
}

/// A wiki page whose permissions are `rules`, on the wiki's roles.
fn team_page(rules: serde_json::Value) -> DataContract {
    contract(json!({
        "page": {
            "type": "object",
            "documentsMutable": true,
            "documentsCountable": true,
            "canBeDeleted": true,
            "properties": {
                "title": { "type": "string", "maxLength": 120, "position": 0 },
                "text": { "type": "string", "maxLength": 2000, "position": 1 },
                "status": { "type": "string", "enum": ["draft", "published"], "maxLength": 9, "position": 2 },
                "views": { "type": "integer", "minimum": 0, "maximum": 1000, "position": 3 }
            },
            "required": ["title", "text", "status", "views"],
            "additionalProperties": false,
            "permissions": rules
        }
    }))
}

/// A subject read without state permits before any role, whatever the rules are named: an
/// owner holding a role that a rule sorting first names is permitted by the owner's rule,
/// with no role read.
#[test]
fn should_permit_by_a_subject_read_without_state_before_any_role() {
    let team = team_page(json!({
        "aEditorsEdit": { "roles": "@editors", "actions": ["replace"], "fields": ["*"] },
        "bOwnerEdits": { "roles": "$owner", "actions": ["replace"], "fields": ["*"] }
    }));
    let mut resolver = Resolver::with_members();
    resolver
        .holders
        .entry("editors".to_string())
        .or_default()
        .insert(AUTHOR);
    let published = stored_document(AUTHOR, page("published", "old"));
    assert_eq!(
        Case::replace(AUTHOR, published, page("published", "fixed"))
            .decide(page_permissions(&team), &mut resolver),
        permitted_by("bOwnerEdits")
    );
    assert!(resolver.role_reads.is_empty());
}

/// A rule whose subject read without state names the actor, and whose `when` then failed, is
/// not judged again for a role it also names: its `when` would read the same totals and fail
/// the same way, and the role would be read for nothing.
#[test]
fn should_judge_a_rule_once_when_two_of_its_subjects_name_the_actor() {
    let team = team_page(json!({
        "ownerOrEditorsWhileFew": {
            "roles": ["$owner", "@editors"],
            "actions": ["replace"],
            "fields": ["*"],
            "when": { "lessThan": [{ "countOf": ["page"] }, 3] }
        }
    }));
    let mut resolver = Resolver::with_members();
    resolver
        .holders
        .entry("editors".to_string())
        .or_default()
        .insert(AUTHOR);
    resolver.total = 5;
    let published = stored_document(AUTHOR, page("published", "old"));
    assert_eq!(
        Case::replace(AUTHOR, published, page("published", "fixed"))
            .decide(page_permissions(&team), &mut resolver),
        NOT_PERMITTED
    );
    assert_eq!(
        resolver.totals_reads,
        [(
            "ownerOrEditorsWhileFew".to_string(),
            TotalsMoment::AfterTheAction
        )]
    );
    assert!(resolver.role_reads.is_empty());
}

/// The read-free refusal leaves an owner's moderator-only change to moderation, as the
/// decision does, even on a type no rule of which grants a replace.
#[test]
fn should_not_refuse_before_reads_an_owners_moderator_only_change() {
    let team = team_page(json!({
        "membersCreate": { "roles": "@member", "actions": ["create"], "fields": ["*"] }
    }));
    let permissions = page_permissions(&team);
    let published = stored_document(AUTHOR, page("published", "old"));
    let mut admitted_change = Case::replace(AUTHOR, published, page("draft", "old"));
    admitted_change.admitted = BTreeSet::from(["status".to_string()]);
    assert_eq!(
        admitted_change.decide(permissions, &mut Resolver::with_members()),
        AuthorizationDecision::ModeratorFieldsOnly {
            price: PriceEffect::NotListed
        }
    );

    let change_set = admitted_change.change_set();
    let empty = BTreeMap::new();
    let moderator_fields = BTreeSet::new();
    let data = Value::Null;
    let system = DocumentSystemValues::default();
    let request = AuthorizationRequest {
        action: DocumentAction::Replace,
        actor_id: AUTHOR,
        owner_id: AUTHOR,
        creator_id: None,
        contract_owner_id: Identifier::new(CONTRACT_OWNER),
        change_set: change_set.as_ref(),
        moderator_fields: &moderator_fields,
        acted_on: &empty,
        data: &data,
        system: &system,
        stored: None,
        barred: false,
    };
    assert_eq!(
        permissions
            .refusal_before_reads(&request, true, PlatformVersion::latest())
            .expect("the decision runs"),
        None
    );
}

/// A request that does not describe its action, which no caller builds, is a fault of the
/// caller, never a permit: a create or a replace without what it writes, a replace without the
/// document it replaces, or a moderator-only change by someone other than the owner.
#[test]
fn should_fail_on_a_request_its_action_does_not_match() {
    let wiki = wiki();
    let permissions = page_permissions(&wiki);
    let published = stored_document(AUTHOR, page("published", "old"));
    let written = page("published", "fixed");
    let changed = ChangeSet::of_replace(
        published.properties(),
        &written,
        &BTreeSet::new(),
        &BTreeSet::new(),
        false,
        &IndexMap::new(),
    );
    let forged = ChangeSet {
        fields: BTreeSet::new(),
        moderator_fields_only: true,
    };
    let moderator_fields = BTreeSet::new();
    let data = data_with_stored_properties(
        Value::from(written),
        Value::from(published.properties().clone()),
    );
    let system = DocumentSystemValues {
        owner_id: Some(AUTHOR),
        actor_id: Some(EDITOR),
        stored: Some(StoredVersion::of_document(&published)),
        ..Default::default()
    };
    let request = AuthorizationRequest {
        action: DocumentAction::Replace,
        actor_id: EDITOR,
        owner_id: AUTHOR,
        creator_id: None,
        contract_owner_id: Identifier::new(CONTRACT_OWNER),
        change_set: Some(&changed),
        moderator_fields: &moderator_fields,
        acted_on: published.properties(),
        data: &data,
        system: &system,
        stored: Some(&published),
        barred: false,
    };
    assert_eq!(
        permissions
            .authorize(
                &request,
                &mut Resolver::with_members(),
                PlatformVersion::latest()
            )
            .expect("the decision runs"),
        permitted_by("editorsFixText")
    );

    let without_change_set = AuthorizationRequest {
        change_set: None,
        ..request
    };
    let without_stored = AuthorizationRequest {
        stored: None,
        ..request
    };
    let forged_moderator_change = AuthorizationRequest {
        change_set: Some(&forged),
        ..request
    };
    let author_as_actor = DocumentSystemValues {
        actor_id: Some(AUTHOR),
        ..system.clone()
    };
    let two_actors = AuthorizationRequest {
        system: &author_as_actor,
        ..request
    };
    let another_owner = AuthorizationRequest {
        owner_id: Identifier::new([40; 32]),
        ..request
    };
    let moderator_change_with_fields = ChangeSet {
        fields: BTreeSet::from(["text".to_string()]),
        moderator_fields_only: true,
    };
    let owners_moderator_change_with_fields = AuthorizationRequest {
        actor_id: AUTHOR,
        system: &author_as_actor,
        change_set: Some(&moderator_change_with_fields),
        ..request
    };
    for (inconsistent, described) in [
        (without_change_set, "a replace without what it writes"),
        (without_stored, "a replace without the document it replaces"),
        (
            forged_moderator_change,
            "a moderator-only change by someone other than the owner",
        ),
        (two_actors, "a `$actorId` other than the actor"),
        (
            another_owner,
            "a replace naming an owner other than the stored document's",
        ),
        (
            owners_moderator_change_with_fields,
            "a moderator-only change that still has fields to judge",
        ),
    ] {
        assert!(
            matches!(
                permissions.authorize(
                    &inconsistent,
                    &mut Resolver::with_members(),
                    PlatformVersion::latest()
                ),
                Err(ProtocolError::CorruptedCodeExecution(_))
            ),
            "{described}"
        );
    }
    for (inconsistent, described) in [
        (without_change_set, "a replace without what it writes"),
        (
            forged_moderator_change,
            "a moderator-only change by someone other than the owner",
        ),
        (two_actors, "a `$actorId` other than the actor"),
        (
            owners_moderator_change_with_fields,
            "a moderator-only change that still has fields to judge",
        ),
    ] {
        assert!(
            matches!(
                permissions.refusal_before_reads(&inconsistent, true, PlatformVersion::latest()),
                Err(ProtocolError::CorruptedCodeExecution(_))
            ),
            "{described}"
        );
    }
}

/// A `when` reading the document's owner, judged without it, does not match: a default never
/// decides a permission.
#[test]
fn should_not_permit_by_a_when_reading_an_owner_it_is_not_given() {
    let team = team_page(json!({
        "othersCreateFor": {
            "roles": "$authenticated",
            "actions": ["create"],
            "fields": ["*"],
            "when": { "notEqual": ["$ownerId", "$actorId"] }
        }
    }));
    let create = Case::create(STRANGER, page("draft", "new"));
    assert_eq!(
        create.decide(page_permissions(&team), &mut Resolver::with_members()),
        NOT_PERMITTED,
        "a create's owner is its writer"
    );
    let change_set = create.change_set();
    let moderator_fields = BTreeSet::new();
    let written = page("draft", "new");
    let data = Value::from(written.clone());
    let without_owner = DocumentSystemValues {
        actor_id: Some(STRANGER),
        stored: Some(StoredVersion::Absent),
        ..Default::default()
    };
    let request = AuthorizationRequest {
        action: DocumentAction::Create,
        actor_id: STRANGER,
        owner_id: STRANGER,
        creator_id: None,
        contract_owner_id: Identifier::new(CONTRACT_OWNER),
        change_set: change_set.as_ref(),
        moderator_fields: &moderator_fields,
        acted_on: &written,
        data: &data,
        system: &without_owner,
        stored: None,
        barred: false,
    };
    assert_eq!(
        page_permissions(&team)
            .authorize(
                &request,
                &mut Resolver::with_members(),
                PlatformVersion::latest()
            )
            .expect("the decision runs"),
        NOT_PERMITTED
    );
}

/// A `when` reading the stored version does not match where the request gives none: a
/// rule granting a replace reads the document it replaces, never the absence a create reads.
#[test]
fn should_not_permit_by_a_when_reading_a_stored_version_it_is_not_given() {
    let team = team_page(json!({
        "othersEditAfterTransfer": {
            "roles": "$authenticated",
            "actions": ["replace"],
            "fields": ["*"],
            "when": { "notEqual": ["$old.$ownerId", "$ownerId"] }
        }
    }));
    let permissions = page_permissions(&team);
    let published = stored_document(AUTHOR, page("published", "old"));
    let written = page("published", "fixed");
    let edit = Case::replace(STRANGER, published.clone(), written.clone());
    assert_eq!(
        edit.decide(permissions, &mut Resolver::with_members()),
        NOT_PERMITTED,
        "the stored owner is the owner"
    );
    let change_set = edit.change_set();
    let moderator_fields = BTreeSet::new();
    let data = data_with_stored_properties(
        Value::from(written),
        Value::from(published.properties().clone()),
    );
    let without_stored_version = DocumentSystemValues {
        owner_id: Some(AUTHOR),
        actor_id: Some(STRANGER),
        stored: Some(StoredVersion::Absent),
        ..Default::default()
    };
    let request = AuthorizationRequest {
        action: DocumentAction::Replace,
        actor_id: STRANGER,
        owner_id: AUTHOR,
        creator_id: None,
        contract_owner_id: Identifier::new(CONTRACT_OWNER),
        change_set: change_set.as_ref(),
        moderator_fields: &moderator_fields,
        acted_on: published.properties(),
        data: &data,
        system: &without_stored_version,
        stored: Some(&published),
        barred: false,
    };
    assert_eq!(
        permissions
            .authorize(
                &request,
                &mut Resolver::with_members(),
                PlatformVersion::latest()
            )
            .expect("the decision runs"),
        NOT_PERMITTED
    );
}
