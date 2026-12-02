//! A role's declaration: the form a [`RoleTarget`] takes in JSON and as a platform value, the
//! grammar a contract writes `config.roles` in.
//!
//! Serializing writes the declaration the role reads back as ([`RoleTarget::to_declaration`]):
//! no `type`, `"$actorId"` where the role keeps the writer's slot, the `$id` pair of an `inList`
//! as its `findBy`, integers in the narrowest type holding them. Deserializing reads a declaration in
//! the role grammar without the protocol version ([`read_role_declaration`]), refusing only
//! what has no place in it. What a protocol version limits, and what a role may read of the
//! contract's document types, is judged at registration.

use super::{RoleDocumentById, RoleTarget, ACTOR_ID};
use crate::data_contract::document_type::class_methods::read_role_declaration;
use crate::data_contract::document_type::property::reference_where::WHERE_CONST;
use crate::data_contract::document_type::property::{
    DocumentPropertyReferenceTarget, DocumentReferenceLookup, LookupKeySource, WhereCondition,
    WhereContainsBound, WhereLiteral, WhereNotEqualBound, WhereOrderingBound,
};
use crate::data_contract::document_type::property_names;
use crate::document::property_names::{ID, OWNER_ID};
use platform_value::{Identifier, Value};
use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;

/// Why a leaf is not one a role takes.
pub(crate) const NOT_A_ROLE_LEAF: &str = "is not one a role takes: a document found by findBy, \
     the element of a list (inList), or a document found by id with findBy { \"$id\": property }";

/// Why a role's lookup may not consume or constrain what it finds.
pub(crate) const CONSUMES_OR_CONSTRAINS: &str =
    "declares consume or constraints: a role only looks up what it finds";

/// Why a role's `findBy` key `key` may not be computed by a function.
pub(crate) fn find_by_function_refusal(key: &str) -> String {
    format!(
        "computes findBy \"{key}\" with a function: a role is a lookup of the acting identity, \
         not a commitment"
    )
}

impl RoleTarget {
    /// The declaration this role reads back as, in the role grammar: an `anyOf` or `allOf` of
    /// its operands' declarations, or a leaf's `type`, `contractId` when it names one,
    /// `documentType`, `findBy`, `inList` and `where`. `Err` says what the role holds that no
    /// declaration writes, which only a role decoded from bytes can.
    pub fn to_declaration(&self) -> Result<Value, String> {
        self.declaration_at("")
    }

    fn declaration_at(&self, path: &str) -> Result<Value, String> {
        let declaration = match self {
            RoleTarget::AnyOf(operands) | RoleTarget::AllOf(operands) => {
                let name = self
                    .combinator()
                    .map(|(combinator, _)| combinator.wire_name())
                    .unwrap_or_default();
                let here = if path.is_empty() {
                    name.to_string()
                } else {
                    format!("{path}.{name}")
                };
                let operands = operands
                    .operands()
                    .iter()
                    .enumerate()
                    .map(|(index, operand)| operand.declaration_at(&format!("{here}[{index}]")))
                    .collect::<Result<Vec<_>, _>>()?;
                return Ok(Value::Map(vec![(
                    Value::Text(name.to_string()),
                    Value::Array(operands),
                )]));
            }
            RoleTarget::Lookup(target) => lookup_declaration(target),
            RoleTarget::ById(leaf) => by_id_declaration(leaf),
        };
        declaration.map_err(|reason| {
            if path.is_empty() {
                reason
            } else {
                format!("at {path} {reason}")
            }
        })
    }
}

/// The declaration of a leaf of the grammar `ownerRefersTo` takes.
fn lookup_declaration(target: &DocumentPropertyReferenceTarget) -> Result<Value, String> {
    match target {
        DocumentPropertyReferenceTarget::DeletableDocumentLookup {
            contract_id,
            document_type_name,
            property_agreement,
            where_conditions,
            lookup,
        } => Ok(leaf_declaration(
            *contract_id,
            document_type_name,
            find_by_declaration(lookup)?,
            None,
            where_declaration(property_agreement.iter(), where_conditions)?,
        )),
        // A role's lookup names no kind and is held as a deletable one
        DocumentPropertyReferenceTarget::PermanentDocumentLookup { .. } => Err(
            "holds a permanentDocument lookup, which no declaration writes: a role leaf names no \
             kind, and its lookup is held as a deletableDocument one"
                .to_string(),
        ),
        DocumentPropertyReferenceTarget::ListElement(list) => {
            let id_property = list.document_id_property().ok_or_else(|| {
                "holds an inList without the property naming its document's id, which only \
                 findBy { \"$id\": property } declares"
                    .to_string()
            })?;
            let find_by = Value::Map(vec![(
                Value::Text(ID.to_string()),
                Value::Text(id_property.to_string()),
            )]);
            let equalities = list
                .property_agreement
                .iter()
                .filter(|(referring, referenced)| {
                    !(referring.as_str() == id_property && referenced.as_str() == ID)
                });
            Ok(leaf_declaration(
                list.contract_id,
                &list.document_type_name,
                find_by,
                Some(&list.in_list),
                where_declaration(equalities, &list.where_conditions)?,
            ))
        }
        _ => Err(NOT_A_ROLE_LEAF.to_string()),
    }
}

/// The declaration of a by-id leaf, `findBy` naming the property holding the id.
fn by_id_declaration(leaf: &RoleDocumentById) -> Result<Value, String> {
    let find_by = Value::Map(vec![(
        Value::Text(ID.to_string()),
        Value::Text(leaf.id_property.clone()),
    )]);
    Ok(leaf_declaration(
        leaf.contract_id,
        &leaf.document_type_name,
        find_by,
        None,
        where_declaration(leaf.property_agreement.iter(), &leaf.where_conditions)?,
    ))
}

/// A leaf's declaration, its keys in the order the grammar's documentation writes them, with no
/// `type`: the kind is the found type's.
fn leaf_declaration(
    contract_id: Option<Identifier>,
    document_type_name: &str,
    find_by: Value,
    in_list: Option<&str>,
    where_entries: Option<Value>,
) -> Value {
    let mut entries = Vec::new();
    if let Some(contract_id) = contract_id {
        entries.push((
            Value::Text(property_names::CONTRACT_ID.to_string()),
            Value::Identifier(contract_id.to_buffer()),
        ));
    }
    entries.push((
        Value::Text(property_names::DOCUMENT_TYPE.to_string()),
        Value::Text(document_type_name.to_string()),
    ));
    entries.push((Value::Text(property_names::FIND_BY.to_string()), find_by));
    if let Some(in_list) = in_list {
        entries.push((
            Value::Text(property_names::IN_LIST.to_string()),
            Value::Text(in_list.to_string()),
        ));
    }
    if let Some(where_entries) = where_entries {
        entries.push((
            Value::Text(property_names::WHERE.to_string()),
            where_entries,
        ));
    }
    Value::Map(entries)
}

/// A lookup's `findBy`: each key of the found document from `"."`, the acting identity, or a
/// property of the acted-on document. A role's lookup neither consumes nor constrains what it
/// finds, and computes no key.
fn find_by_declaration(lookup: &DocumentReferenceLookup) -> Result<Value, String> {
    if lookup.consume || lookup.minimum_age_blocks.is_some() || lookup.choose_first.is_some() {
        return Err(CONSUMES_OR_CONSTRAINS.to_string());
    }
    let mut entries = Vec::with_capacity(lookup.keys.len());
    for (key, source) in &lookup.keys {
        if let LookupKeySource::Hash(_) = source {
            return Err(find_by_function_refusal(key));
        }
        entries.push((
            Value::Text(key.clone()),
            Value::Text(source.as_str().to_string()),
        ));
    }
    Ok(Value::Map(entries))
}

/// A leaf's `where`, `None` when it compares nothing: each equality keyed by the found
/// document's property and valued by the acted-on document's, `"$actorId"` for the writer's
/// slot, and each other entry keyed by the found document's property.
fn where_declaration<'a>(
    equalities: impl Iterator<Item = (&'a String, &'a String)>,
    conditions: &'a BTreeMap<String, WhereCondition>,
) -> Result<Option<Value>, String> {
    let mut entries: BTreeMap<&str, Value> = BTreeMap::new();
    let compared = equalities
        .map(|(referring, referenced)| {
            let referring = if referring == OWNER_ID {
                ACTOR_ID
            } else {
                referring.as_str()
            };
            (referenced.as_str(), Value::Text(referring.to_string()))
        })
        .chain(conditions.iter().map(|(referenced, condition)| {
            (referenced.as_str(), condition_declaration(condition))
        }));
    for (referenced, entry) in compared {
        if entries.insert(referenced, entry).is_some() {
            return Err(format!(
                "compares the found document's \"{referenced}\" twice, which a where, keyed by \
                 the found document's property, never declares"
            ));
        }
    }
    if entries.is_empty() {
        return Ok(None);
    }
    Ok(Some(Value::Map(
        entries
            .into_iter()
            .map(|(referenced, entry)| (Value::Text(referenced.to_string()), entry))
            .collect(),
    )))
}

/// A `where` condition as declared: an object of one keyword.
fn condition_declaration(condition: &WhereCondition) -> Value {
    let constant = |literal: &WhereLiteral| {
        Value::Map(vec![(
            Value::Text(WHERE_CONST.to_string()),
            literal_declaration(literal),
        )])
    };
    let bound = match condition {
        WhereCondition::Constant(literal) => literal_declaration(literal),
        WhereCondition::NotEqual(WhereNotEqualBound::Property(path))
        | WhereCondition::Contains(WhereContainsBound::Property(path))
        | WhereCondition::ContainsAll(path)
        | WhereCondition::Ordering {
            bound: WhereOrderingBound::Property(path),
            ..
        } => Value::Text(path.clone()),
        WhereCondition::NotEqual(WhereNotEqualBound::Writer | WhereNotEqualBound::Actor)
        | WhereCondition::Contains(WhereContainsBound::Writer | WhereContainsBound::Actor) => {
            Value::Text(ACTOR_ID.to_string())
        }
        WhereCondition::NotEqual(WhereNotEqualBound::Constant(literal)) => constant(literal),
        WhereCondition::In(literals) => {
            Value::Array(literals.iter().map(literal_declaration).collect())
        }
        WhereCondition::Ordering {
            bound: WhereOrderingBound::Constant(integer),
            ..
        } => constant(&WhereLiteral::Integer(*integer)),
        WhereCondition::Ordering {
            bound: WhereOrderingBound::System(property),
            ..
        } => Value::Text(property.name().to_string()),
    };
    Value::Map(vec![(
        Value::Text(condition.wire_name().to_string()),
        bound,
    )])
}

/// A literal as declared, an integer in the narrowest type holding it: unsigned when it is not
/// negative, so one integer is always written alike. A role read holds no integer past 64 bits;
/// one decoded from bytes may, and is written as 128 bits for registration to refuse on reading
/// it back.
fn literal_declaration(literal: &WhereLiteral) -> Value {
    match literal {
        WhereLiteral::Integer(integer) => u64::try_from(*integer)
            .map(Value::U64)
            .or_else(|_| i64::try_from(*integer).map(Value::I64))
            .unwrap_or(Value::I128(*integer)),
        WhereLiteral::Boolean(flag) => Value::Bool(*flag),
        WhereLiteral::Text(text) => Value::Text(text.clone()),
    }
}

/// A declaration as serde writes it: an identifier in [`Identifier`]'s own form (base58 text in
/// JSON, an identifier in a platform value), everything else as the value writes itself.
struct DeclarationForm<'a>(&'a Value);

impl Serialize for DeclarationForm<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Identifier(bytes) => Identifier::new(*bytes).serialize(serializer),
            Value::Map(entries) => {
                let mut map = serializer.serialize_map(Some(entries.len()))?;
                for (key, value) in entries {
                    map.serialize_entry(key, &DeclarationForm(value))?;
                }
                map.end()
            }
            Value::Array(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(&DeclarationForm(item))?;
                }
                seq.end()
            }
            value => value.serialize(serializer),
        }
    }
}

impl Serialize for RoleTarget {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let declaration = self.to_declaration().map_err(serde::ser::Error::custom)?;
        DeclarationForm(&declaration).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for RoleTarget {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let declaration = Value::deserialize(deserializer)?;
        read_role_declaration(&declaration).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::super::RoleOperands;
    use super::*;
    use crate::data_contract::document_type::property::ListElementReference;
    use platform_value::platform_value;

    fn contract_id() -> Identifier {
        Identifier::new([3; 32])
    }

    /// A role of every leaf the grammar has: a lookup by the actor whose `where` holds an
    /// equality and an ordering by a constant, an `inList` of another contract, and a by-id leaf
    /// naming the actor by an equality, beside an `in`.
    fn declaration() -> Value {
        platform_value!({
            "anyOf": [
                {
                    "documentType": "member",
                    "findBy": { "identityId": "." },
                    "where": {
                        "rank": { "greaterThanOrEqual": { "const": 3u64 } },
                        "teamId": "teamId"
                    }
                },
                {
                    "contractId": contract_id(),
                    "documentType": "roster",
                    "findBy": { "$id": "rosterId" },
                    "inList": "members"
                },
                {
                    "documentType": "project",
                    "findBy": { "$id": "projectId" },
                    "where": {
                        "$ownerId": "$actorId",
                        "state": { "in": ["open", "review"] }
                    }
                }
            ]
        })
    }

    /// What a role reads as, it writes back: the actor in the writer's slot as `"$actorId"`, the
    /// `$id` pair of an `inList` as its `findBy`, an integer in the narrowest type holding it.
    #[test]
    fn should_write_the_declaration_a_role_reads_back_as() {
        let role = read_role_declaration(&declaration()).expect("the declaration reads");
        assert_eq!(role.to_declaration(), Ok(declaration()));
        // The writer's slot holds the actor
        let RoleTarget::AnyOf(operands) = &role else {
            panic!("the role is an anyOf: {role:?}");
        };
        let RoleTarget::ById(by_id) = &operands.operands()[2] else {
            panic!("the third operand is found by id: {role:?}");
        };
        assert_eq!(
            by_id.property_agreement.get(OWNER_ID).map(String::as_str),
            Some(OWNER_ID)
        );
        let value = platform_value::to_value(&role).expect("the role serializes");
        assert_eq!(value, declaration());
        let json = serde_json::to_value(&role).expect("the role serializes to JSON");
        assert_eq!(
            json["anyOf"][1]["contractId"],
            serde_json::json!(
                contract_id().to_string(platform_value::string_encoding::Encoding::Base58)
            )
        );
        let read_back: RoleTarget = serde_json::from_value(json).expect("the JSON reads back");
        assert_eq!(read_back, role);
    }

    /// Past the integers JSON writes, from `i64::MIN` to `u64::MAX`, a literal is refused as the
    /// role is read, in a platform value's 128-bit integers as in any other spelling; at them it
    /// is read and written back.
    #[test]
    fn should_read_only_the_integers_json_writes() {
        let bounded = |constant: Value, tiers: Vec<Value>| {
            platform_value!({
                "documentType": "member",
                "findBy": { "identityId": "." },
                "where": {
                    "rank": { "lessThanOrEqual": { "const": constant } },
                    "tier": { "notEqual": { "const": tiers[0].clone() } },
                    "level": { "in": tiers }
                }
            })
        };
        let at_the_bounds = bounded(
            Value::U64(u64::MAX),
            vec![Value::I64(i64::MIN), Value::U64(u64::MAX)],
        );
        let role = read_role_declaration(&at_the_bounds).expect("the role reads");
        assert_eq!(
            read_role_declaration(&role.to_declaration().expect("the role writes")),
            Ok(role.clone())
        );
        assert!(serde_json::to_value(&role).is_ok());

        let past_u64 = i128::from(u64::MAX) + 1;
        let below_i64 = i128::from(i64::MIN) - 1;
        for (declaration, refused) in [
            (
                bounded(
                    Value::U128(past_u64 as u128),
                    vec![Value::U64(1), Value::U64(2)],
                ),
                past_u64,
            ),
            (
                bounded(Value::U64(1), vec![Value::I128(below_i64), Value::U64(2)]),
                below_i64,
            ),
            (
                bounded(Value::I128(below_i64), vec![Value::U64(1), Value::U64(2)]),
                below_i64,
            ),
        ] {
            let read = read_role_declaration(&declaration);
            assert!(
                read.as_ref().is_err_and(|refusal| refusal
                    .contains(&format!("{refused}, outside the integers JSON writes"))),
                "{read:?}"
            );
        }
    }

    /// A member found by the actor, its lookup and `where` changed by `change`.
    fn member_changed(
        change: impl FnOnce(&mut DocumentReferenceLookup, &mut BTreeMap<String, WhereCondition>),
    ) -> RoleTarget {
        let mut role = read_role_declaration(&platform_value!({
            "documentType": "member",
            "findBy": { "identityId": "." },
            "where": { "teamId": "teamId" }
        }))
        .expect("the declaration reads");
        let RoleTarget::Lookup(DocumentPropertyReferenceTarget::DeletableDocumentLookup {
            lookup,
            where_conditions,
            ..
        }) = &mut role
        else {
            panic!("the role is a lookup: {role:?}");
        };
        change(lookup, where_conditions);
        role
    }

    /// A role decoded from bytes may hold what no declaration writes; writing it is refused,
    /// saying what it holds.
    #[test]
    fn should_refuse_to_write_a_role_no_declaration_writes() {
        let consuming = member_changed(|lookup, _| lookup.consume = true);
        // An equality and a condition on one property of the found document
        let compared_twice = member_changed(|_, where_conditions| {
            where_conditions.insert(
                "teamId".to_string(),
                WhereCondition::Constant(WhereLiteral::Boolean(true)),
            );
        });
        let list_without_id = RoleTarget::Lookup(DocumentPropertyReferenceTarget::ListElement(
            ListElementReference {
                contract_id: None,
                document_type_name: "roster".to_string(),
                property_agreement: BTreeMap::new(),
                where_conditions: BTreeMap::new(),
                in_list: "members".to_string(),
            },
        ));
        let identity_operand = RoleTarget::AllOf(RoleOperands::new(vec![
            member_changed(|_, _| {}),
            RoleTarget::Lookup(DocumentPropertyReferenceTarget::Identity),
        ]));
        // A lookup of a named kind, which a role leaf never declares
        let permanent_lookup = match member_changed(|_, _| {}) {
            RoleTarget::Lookup(DocumentPropertyReferenceTarget::DeletableDocumentLookup {
                contract_id,
                document_type_name,
                property_agreement,
                where_conditions,
                lookup,
            }) => RoleTarget::Lookup(DocumentPropertyReferenceTarget::PermanentDocumentLookup {
                contract_id,
                document_type_name,
                property_agreement,
                where_conditions,
                lookup,
            }),
            role => panic!("the member is a deletable lookup: {role:?}"),
        };
        for (role, refusal) in [
            (consuming, CONSUMES_OR_CONSTRAINS.to_string()),
            (
                compared_twice,
                "compares the found document's \"teamId\" twice".to_string(),
            ),
            (
                list_without_id,
                "holds an inList without the property naming its document's id".to_string(),
            ),
            (identity_operand, format!("at allOf[1] {NOT_A_ROLE_LEAF}")),
            (
                permanent_lookup,
                "holds a permanentDocument lookup, which no declaration writes".to_string(),
            ),
        ] {
            let written = role.to_declaration();
            assert!(
                written
                    .as_ref()
                    .is_err_and(|reason| reason.contains(&refusal)),
                "expected {refusal:?}: {written:?}"
            );
            assert!(serde_json::to_value(&role).is_err());
        }
    }
}
