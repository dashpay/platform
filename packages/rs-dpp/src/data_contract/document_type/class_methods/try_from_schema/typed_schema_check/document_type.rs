//! The keywords of a document type itself: the root of a definition.
//!
//! The grammar holds the root's shape: `type`, `properties` and `additionalProperties` are
//! always there, `type` is `object` and `additionalProperties` is `false`, every flag is a
//! boolean and every code is one the schema check admits. What is left is checked here.

use super::{
    indexes, properties, references, rules, Checked, Place, MAX_APPROVALS, MAX_NAME_CHARS,
    MAX_PARAMS, MAX_TOKEN_AMOUNT,
};
use crate::data_contract::document_type::definition::v0::abilities::{
    ActionFees, ModeratorAbilities, TokenCosts,
};
use crate::data_contract::document_type::definition::v0::permissions::PermissionRule;
use crate::data_contract::document_type::definition::v0::support::{OneOrMany, OrderedMap};
use crate::data_contract::document_type::definition::DocumentTypeDefinitionV0;
use crate::data_contract::document_type::schema::enrich_with_base_schema::v1::SYSTEM_GENERATED_FIELDS;

/// Checks the keywords `definition` holds at its root, and everything under them.
pub(super) fn check(root: &Place<'_>, definition: &DocumentTypeDefinitionV0) -> Checked {
    root.at("properties", |place| {
        properties::document_properties(place, &definition.properties)
    })?;
    if let Some(required) = &definition.required {
        // The schema checked holds `required` without the system timestamps, which the base
        // schema takes out of it
        root.at("required", |place| {
            let kept: Vec<&str> = required
                .iter()
                .map(String::as_str)
                .filter(|name| !SYSTEM_GENERATED_FIELDS.contains(name))
                .collect();
            place.distinct_texts(&kept)
        })?;
    }
    if let Some(indices) = &definition.indices {
        root.at("indices", |place| indexes::check(place, indices))?;
    }
    for (keyword, property) in [
        ("documentsSummable", &definition.documents_summable),
        ("documentsAverageable", &definition.documents_averageable),
    ] {
        if let Some(property) = property {
            root.at(keyword, |place| place.word(property))?;
        }
    }
    if let Some(abilities) = &definition.moderator_abilities {
        root.at("moderatorAbilities", |place| {
            moderator_abilities(place, abilities)
        })?;
    }
    if let Some(ttl) = definition.ttl {
        root.at("ttl", |place| {
            place.ensure(ttl >= 1, || {
                "a document lives at least 1 second".to_string()
            })
        })?;
    }
    if let Some(private) = &definition.private {
        root.at("private", |place| {
            place.at("entrySize", |place| {
                place.ensure(private.entry_size >= 1, || {
                    "an entry is at least 1 byte".to_string()
                })
            })
        })?;
    }
    if let Some(payload) = &definition.entry_payload {
        root.at("entryPayload", |place| {
            for (index, name) in payload.iter().enumerate() {
                place.at(index, |place| {
                    place.text_length(name, 1, Some(MAX_NAME_CHARS))
                })?;
            }
            place.count(payload.len(), 1, Some(MAX_PARAMS))?;
            place.distinct_texts(payload)
        })?;
    }
    if let Some(fees) = &definition.action_fees {
        root.at("actionFees", |place| action_fees(place, fees))?;
    }
    if let Some(costs) = &definition.token_cost {
        root.at("tokenCost", |place| token_costs(place, costs))?;
    }
    for (keyword, reference) in [
        ("ownerRefersTo", &definition.owner_refers_to),
        ("creatorRefersTo", &definition.creator_refers_to),
    ] {
        if let Some(reference) = reference {
            root.at(keyword, |place| references::owner(place, reference))?;
        }
    }
    for (keyword, named) in [
        ("propertyConstraints", &definition.property_constraints),
        ("deleteConstraints", &definition.delete_constraints),
    ] {
        if let Some(named) = named {
            root.at(keyword, |place| rules::named(place, named))?;
        }
    }
    // `retractedWhen` and the `when` of an `immutable` entry are single rules, which the
    // grammar writes as an object of one key: the schema check asks no more of them
    if let Some(dependent) = &definition.dependent_required {
        root.at("dependentRequired", |place| {
            for (name, names) in dependent.iter() {
                place.at(name, |place| place.distinct_texts(names))?;
            }
            Ok(())
        })?;
    }
    if definition.range_averageable.is_some() {
        root.at("rangeAverageable", |place| {
            place.requires(
                definition.documents_averageable.is_some(),
                "documentsAverageable",
            )
        })?;
    }
    if definition.range_summable.is_some() && definition.documents_averageable.is_none() {
        root.at("rangeSummable", |place| {
            place.requires(definition.documents_summable.is_some(), "documentsSummable")
        })?;
    }
    Ok(())
}

/// `permissions`, under the generation of the check admitting it: each rule named by a word,
/// listing no subject, action or field twice. The grammar holds the rest of a rule's shape;
/// what its subjects, actions, fields and condition say is read by the parser.
pub(super) fn permissions(place: &Place<'_>, rules: &OrderedMap<PermissionRule>) -> Checked {
    for (name, rule) in rules.iter() {
        place.at(name, |place| {
            place.word(name)?;
            if let OneOrMany::Many(subjects) = &rule.roles {
                place.at("roles", |place| place.distinct_texts(subjects))?;
            }
            place.at("actions", |place| place.distinct_values(&rule.actions))?;
            if let Some(fields) = &rule.fields {
                place.at("fields", |place| place.distinct_texts(fields))?;
            }
            Ok(())
        })?;
    }
    Ok(())
}

/// `moderatorAbilities`: at least one ability, `deleteWithin` from 1 second, `deleteSettled`
/// naming something and from 1 to 31 approvals, and the lists of properties not empty, of
/// names of a character or more, none twice.
fn moderator_abilities(place: &Place<'_>, abilities: &ModeratorAbilities) -> Checked {
    place.ensure(!abilities.declared_keywords().is_empty(), || {
        "declares no ability".to_string()
    })?;
    if let Some(within) = abilities.delete_within {
        place.at("deleteWithin", |place| {
            place.ensure(within >= 1, || "is at least 1 second".to_string())
        })?;
    }
    if let Some(settled) = &abilities.delete_settled {
        place.at("deleteSettled", |place| {
            place.ensure(!settled.declared_keywords().is_empty(), || {
                "declares nothing".to_string()
            })?;
            if let Some(approvals) = settled.approvals {
                place.at("approvals", |place| {
                    place.ensure((1..=MAX_APPROVALS).contains(&approvals), || {
                        format!("{approvals} approvals are not 1 to {MAX_APPROVALS}")
                    })
                })?;
            }
            Ok(())
        })?;
    }
    for (keyword, fields) in [
        ("deleteKeepsFields", &abilities.delete_keeps_fields),
        ("changeFields", &abilities.change_fields),
    ] {
        if let Some(fields) = fields {
            place.at(keyword, |place| {
                for (index, field) in fields.iter().enumerate() {
                    place.at(index, |place| place.text_length(field, 1, None))?;
                }
                place.count(fields.len(), 1, None)?;
                place.distinct_texts(fields)
            })?;
        }
    }
    Ok(())
}

/// `actionFees`: each action's fee naming a share, and each share at most `i64::MAX`.
fn action_fees(place: &Place<'_>, fees: &ActionFees) -> Checked {
    for (action, fee) in [
        ("create", &fees.create),
        ("replace", &fees.replace),
        ("delete", &fees.delete),
        ("transfer", &fees.transfer),
        ("update_price", &fees.update_price),
        ("purchase", &fees.purchase),
    ] {
        let Some(fee) = fee else {
            continue;
        };
        place.at(action, |place| {
            place.ensure(!fee.declared_keywords().is_empty(), || {
                "names no share".to_string()
            })?;
            for (payer, share) in [("owner", fee.owner), ("moderators", fee.moderators)] {
                if let Some(share) = share {
                    place.at(payer, |place| {
                        place.ensure(i64::try_from(share).is_ok(), || {
                            format!("{share} is more than {}", i64::MAX)
                        })
                    })?;
                }
            }
            Ok(())
        })?;
    }
    Ok(())
}

/// `tokenCost`: each action's token position at most 65535 and amount from 1 to 2^48 - 1.
fn token_costs(place: &Place<'_>, costs: &TokenCosts) -> Checked {
    for (action, cost) in [
        ("create", &costs.create),
        ("replace", &costs.replace),
        ("delete", &costs.delete),
        ("transfer", &costs.transfer),
        ("update_price", &costs.update_price),
        ("purchase", &costs.purchase),
    ] {
        let Some(cost) = cost else {
            continue;
        };
        place.at(action, |place| {
            place.at("tokenPosition", |place| {
                place.ensure(cost.token_position <= u64::from(u16::MAX), || {
                    format!("{} is more than {}", cost.token_position, u16::MAX)
                })
            })?;
            place.at("amount", |place| {
                place.ensure((1..=MAX_TOKEN_AMOUNT).contains(&cost.amount), || {
                    format!("{} is not 1 to {MAX_TOKEN_AMOUNT}", cost.amount)
                })
            })
        })?;
    }
    Ok(())
}
