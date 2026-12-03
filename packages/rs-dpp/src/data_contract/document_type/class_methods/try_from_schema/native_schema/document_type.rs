//! The document schema's own keywords: its shape, its flags and the document-type keywords
//! (`moderatorAbilities`, `actionFees`, `tokenCost`, `immutable` and the rest).

use super::*;
use crate::data_contract::document_type::permissions::{
    PERMISSIONS, RULE_ACTIONS, RULE_FIELDS, RULE_ROLES, RULE_WHEN,
};

/// The system properties a document schema's `properties` may name, each with any schema
/// whose patterns compile ([`Checker::compiled_patterns`]).
pub(in super::super) const SYSTEM_PROPERTIES: [&str; 12] = [
    "$id",
    "$ownerId",
    "$revision",
    "$createdAt",
    "$updatedAt",
    "$transferredAt",
    "$createdAtBlockHeight",
    "$updatedAtBlockHeight",
    "$transferredAtBlockHeight",
    "$createdAtCoreBlockHeight",
    "$updatedAtCoreBlockHeight",
    "$transferredAtCoreBlockHeight",
];

/// The `$schema` the base schema gives every document schema.
pub(super) const DOCUMENT_SCHEMA_URI: &str =
    "https://github.com/dashpay/platform/blob/master/packages/rs-dpp/schema/meta_schemas/document/v1/document-meta.json";

/// The keys of a document schema: those of the document meta-schema it replaces, and
/// `private` and `canBeErased`, which no meta-schema has.
pub(in crate::data_contract) const ROOT_KEYS: [&str; 45] = [
    "type",
    "$schema",
    "$defs",
    "indices",
    "signatureSecurityLevelRequirement",
    "documentsKeepHistory",
    "keepsTransferHistory",
    "keepsPurchaseHistory",
    "keepsPricingHistory",
    "documentsMutable",
    "canBeDeleted",
    "canBeErased",
    "transferable",
    "tradeMode",
    "creationRestrictionMode",
    "requiresIdentityEncryptionBoundedKey",
    "requiresIdentityDecryptionBoundedKey",
    "documentsCountable",
    "rangeCountable",
    "documentsSummable",
    "rangeSummable",
    "documentsAverageable",
    "rangeAverageable",
    "moderatorAbilities",
    "ttl",
    "private",
    "indexOnly",
    "entryPayload",
    "actionFees",
    "tokenCost",
    "properties",
    "transient",
    "immutable",
    "retractedWhen",
    "ownerRefersTo",
    "creatorRefersTo",
    "propertyConstraints",
    "deleteConstraints",
    "additionalProperties",
    "required",
    "$comment",
    "description",
    "minProperties",
    "maxProperties",
    "dependentRequired",
];

/// The keys of a document schema under native check generation 2: generation 1's
/// ([`ROOT_KEYS`]) and `permissions`, a document type's permission rules.
pub(in crate::data_contract) const ROOT_KEYS_V2: [&str; ROOT_KEYS.len() + 1] = {
    let mut keys = [""; ROOT_KEYS.len() + 1];
    let mut index = 0;
    while index < ROOT_KEYS.len() {
        keys[index] = ROOT_KEYS[index];
        index += 1;
    }
    keys[ROOT_KEYS.len()] = PERMISSIONS;
    keys
};

/// The keys of one rule of `permissions`.
const PERMISSION_RULE_KEYS: [&str; 4] = [RULE_ROLES, RULE_ACTIONS, RULE_FIELDS, RULE_WHEN];

/// The document actions `actionFees` and `tokenCost` price.
const DOCUMENT_ACTIONS: [&str; 6] = [
    "create",
    "replace",
    "delete",
    "transfer",
    "update_price",
    "purchase",
];

impl Checker<'_> {
    pub(super) fn root(&self, root: &JsonValue) -> Checked {
        self.root_closed_to(root, &ROOT_KEYS)
    }

    /// The document schema `root`, holding only the keys `root_keys` lists: [`ROOT_KEYS`]
    /// under generation 1, [`ROOT_KEYS_V2`] under generation 2.
    pub(super) fn root_closed_to(&self, root: &JsonValue, root_keys: &[&str]) -> Checked {
        let map = self.object(root)?;
        self.required(
            map,
            &["$schema", "type", "properties", "additionalProperties"],
        )?;
        self.closed(map, root_keys)?;
        for (key, value) in map {
            self.at(key, |c| c.root_keyword(key, value))?;
        }
        if map.contains_key("rangeAverageable") {
            self.required(map, &["documentsAverageable"])?;
        }
        if map.contains_key("rangeSummable") && !map.contains_key("documentsAverageable") {
            self.required(map, &["documentsSummable"])?;
        }
        Ok(())
    }

    fn root_keyword(&self, key: &str, value: &JsonValue) -> Checked {
        match key {
            "type" => {
                self.string(value)?;
                self.constant(value, &json!("object"))
            }
            "$schema" => {
                self.string(value)?;
                self.constant(value, &json!(DOCUMENT_SCHEMA_URI))
            }
            "$defs" => self.property_map(value),
            "indices" => self.indices(value),
            "signatureSecurityLevelRequirement" => {
                self.integer(value, None, None)?;
                self.one_of_integers(value, &[1, 2, 3])
            }
            "documentsKeepHistory"
            | "keepsTransferHistory"
            | "keepsPurchaseHistory"
            | "keepsPricingHistory"
            | "documentsMutable"
            | "documentsCountable"
            | "rangeCountable"
            | "rangeSummable"
            | "rangeAverageable"
            | "indexOnly" => self.boolean(value),
            "canBeErased" => self.boolean(value),
            "canBeDeleted" => self.one_of(
                value,
                &[json!(true), json!(false), json!("onlyWhenConsumed")],
            ),
            "transferable" | "tradeMode" => {
                self.integer(value, None, None)?;
                self.one_of_integers(value, &[0, 1])
            }
            "creationRestrictionMode"
            | "requiresIdentityEncryptionBoundedKey"
            | "requiresIdentityDecryptionBoundedKey" => {
                self.integer(value, None, None)?;
                self.one_of_integers(value, &[0, 1, 2])
            }
            "documentsSummable" | "documentsAverageable" => {
                self.string_of_length(value, 1, Some(64))?;
                self.word(value)
            }
            "moderatorAbilities" => self.moderator_abilities(value),
            // Reached under generation 2 only: generation 1's keys do not admit it
            PERMISSIONS => self.permissions(value),
            "ttl" => self.integer(value, Some(1), Some(i64::from(u32::MAX))),
            "private" => self.private_document(value),
            "entryPayload" => {
                let items = self.array(value)?;
                for (index, item) in items.iter().enumerate() {
                    self.at(index, |c| c.string_of_length(item, 1, Some(64)).map(drop))?;
                }
                self.item_count(items, Some(1), Some(16))?;
                self.unique(items)
            }
            "actionFees" => self.action_fees(value),
            "tokenCost" => self.token_cost(value),
            "properties" => self.root_properties(value),
            "transient" => {
                let items = self.array(value)?;
                for (index, item) in items.iter().enumerate() {
                    self.at(index, |c| c.string(item).map(drop))?;
                }
                Ok(())
            }
            "immutable" => self.immutable(value),
            "retractedWhen" => {
                let map = self.object(value)?;
                self.property_count(map, Some(1), Some(1))
            }
            "ownerRefersTo" | "creatorRefersTo" => self.owner_refers_to(value),
            "propertyConstraints" | "deleteConstraints" => {
                let map = self.object(value)?;
                for (name, rule) in map {
                    self.name_matching(name, WORD_PATTERN, is_word(name))?;
                    self.at(name, |c| c.constraint(rule))?;
                }
                self.property_count(map, Some(1), None)
            }
            "additionalProperties" => {
                self.boolean(value)?;
                self.constant(value, &json!(false))
            }
            "required" => self.string_array(value),
            "$comment" | "description" => self.string(value).map(drop),
            "minProperties" | "maxProperties" => self.non_negative_integer(value),
            "dependentRequired" => {
                let map = self.object(value)?;
                for (name, names) in map {
                    self.at(name, |c| c.string_array(names))?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// The document schema's own `properties`: system properties with any schema, the
    /// others named by words, 1 to 100 of them.
    fn root_properties(&self, value: &JsonValue) -> Checked {
        let map = self.object(value)?;
        for (name, schema) in map {
            if SYSTEM_PROPERTIES.contains(&name.as_str()) {
                self.at(name, |c| c.compiled_patterns(schema))?;
                continue;
            }
            if !is_word(name) {
                // A word, or one of the system names
                return Err(self.name_error(
                    name,
                    "oneOfNotValid",
                    json!({}),
                    format!("\"{name}\" is not valid under any of the schemas listed in the 'oneOf' keyword"),
                ));
            }
            self.at(name, |c| c.property_schema(schema))?;
        }
        self.property_count(map, Some(1), Some(100))
    }

    /// A document type's `permissions`, as far as its shape goes: rules by name, each an
    /// object of `roles` (a string or a list of strings) and `actions` (a list of strings),
    /// with `fields` (a list of strings) and `when` (an object). What the names, the actions,
    /// the fields and the condition say is read by the parser.
    fn permissions(&self, value: &JsonValue) -> Checked {
        let map = self.object(value)?;
        for (name, rule) in map {
            self.name_matching(name, WORD_PATTERN, is_word(name))?;
            self.at(name, |c| {
                let rule = c.object(rule)?;
                c.required(rule, &[RULE_ROLES, RULE_ACTIONS])?;
                c.closed(rule, &PERMISSION_RULE_KEYS)?;
                c.member(rule, RULE_ROLES, |c, roles| match roles {
                    JsonValue::String(_) => Ok(()),
                    _ => c.string_array(roles),
                })?;
                c.member(rule, RULE_ACTIONS, |c, actions| c.string_array(actions))?;
                c.member(rule, RULE_FIELDS, |c, fields| c.string_array(fields))?;
                c.member(rule, RULE_WHEN, |c, when| c.object(when).map(drop))
            })?;
        }
        Ok(())
    }

    /// The `private` object of a private document type, a rule of protocol version 15 alone:
    /// `entrySize`, an integer from 1, and nothing else. The parse holds `entrySize` to
    /// `max_private_document_entry_size` and the type to what a private type may declare.
    fn private_document(&self, value: &JsonValue) -> Checked {
        let map = self.object(value)?;
        self.required(map, &["entrySize"])?;
        self.closed(map, &["entrySize"])?;
        for (name, entry_size) in map {
            self.at(name, |c| {
                c.integer(entry_size, Some(1), Some(i64::from(u32::MAX)))
            })?;
        }
        Ok(())
    }

    fn moderator_abilities(&self, value: &JsonValue) -> Checked {
        let map = self.object(value)?;
        self.closed(
            map,
            &[
                "delete",
                "deleteWithin",
                "deleteKeepsRecord",
                "deleteRefundsOwner",
                "deleteSettled",
                "deleteKeepsFields",
                "changeFields",
            ],
        )?;
        self.property_count(map, Some(1), None)?;
        for (name, ability) in map {
            self.at(name, |c| match name.as_str() {
                "delete" | "deleteKeepsRecord" | "deleteRefundsOwner" => c.boolean(ability),
                "deleteWithin" => c.integer(ability, Some(1), Some(i64::from(u32::MAX))),
                "deleteSettled" => {
                    let settled = c.object(ability)?;
                    c.closed(
                        settled,
                        &["leader", "approvals", "approversPredateDocument"],
                    )?;
                    c.property_count(settled, Some(1), None)?;
                    c.member(settled, "leader", |c, value| c.boolean(value))?;
                    c.member(settled, "approvals", |c, value| {
                        c.integer(value, Some(1), Some(31))
                    })?;
                    c.member(settled, "approversPredateDocument", |c, value| {
                        c.boolean(value)
                    })
                }
                "deleteKeepsFields" | "changeFields" => {
                    let items = c.array(ability)?;
                    for (index, item) in items.iter().enumerate() {
                        c.at(index, |c| c.string_of_length(item, 1, None).map(drop))?;
                    }
                    c.item_count(items, Some(1), None)?;
                    c.unique(items)
                }
                _ => Ok(()),
            })?;
        }
        Ok(())
    }

    fn action_fees(&self, value: &JsonValue) -> Checked {
        let map = self.object(value)?;
        let mut allowed = vec!["pricing"];
        allowed.extend(DOCUMENT_ACTIONS);
        self.closed(map, &allowed)?;
        for (name, fee) in map {
            self.at(name, |c| {
                if name == "pricing" {
                    c.string(fee)?;
                    return c.one_of_strings(fee, &["feeMultiplier", "fixed"]);
                }
                let fee = c.object(fee)?;
                c.closed(fee, &["owner", "moderators"])?;
                c.property_count(fee, Some(1), None)?;
                for payer in ["owner", "moderators"] {
                    c.member(fee, payer, |c, value| {
                        c.integer(value, Some(0), Some(i64::MAX))
                    })?;
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    fn token_cost(&self, value: &JsonValue) -> Checked {
        let map = self.object(value)?;
        self.closed(map, &DOCUMENT_ACTIONS)?;
        for (name, cost) in map {
            self.at(name, |c| {
                let cost = c.object(cost)?;
                c.closed(
                    cost,
                    &[
                        "contractId",
                        "tokenPosition",
                        "amount",
                        "effect",
                        "gasFeesPaidBy",
                        "optional",
                    ],
                )?;
                c.required(cost, &["tokenPosition", "amount"])?;
                c.member(cost, "contractId", |c, value| {
                    let items = c.array(value)?;
                    c.item_count(items, Some(32), Some(32))?;
                    // `byteArray`, as the meta-schema check applied it
                    for (index, item) in items.iter().enumerate() {
                        match item.as_u64() {
                            None => return c.at(index, |c| Err(c.type_error(item, &["integer"]))),
                            Some(byte) if byte > u64::from(u8::MAX) => {
                                return c.at(index, |c| {
                                    Err(c.fail_with(
                                        "maximum",
                                        format!("{item} is greater than the maximum of 255"),
                                        json!({ "maximum": u8::MAX }),
                                        "",
                                    ))
                                })
                            }
                            Some(_) => {}
                        }
                    }
                    Ok(())
                })?;
                c.member(cost, "tokenPosition", |c, value| {
                    c.integer(value, Some(0), Some(65535))
                })?;
                c.member(cost, "amount", |c, value| {
                    c.integer(value, Some(1), Some(281_474_976_710_655))
                })?;
                c.member(cost, "effect", |c, value| {
                    c.integer(value, None, None)?;
                    c.one_of_integers(value, &[0, 1])
                })?;
                c.member(cost, "gasFeesPaidBy", |c, value| {
                    c.integer(value, None, None)?;
                    c.one_of_integers(value, &[0, 1, 2])
                })?;
                c.member(cost, "optional", |c, value| c.boolean(value))
            })?;
        }
        Ok(())
    }

    fn immutable(&self, value: &JsonValue) -> Checked {
        let items = self.array(value)?;
        for (index, item) in items.iter().enumerate() {
            self.at(index, |c| {
                if item.is_string() {
                    return Ok(());
                }
                c.within("anyOf", item, |c| {
                    let entry = c.object(item)?;
                    c.closed(entry, &["property", "when"])?;
                    c.required(entry, &["property", "when"])?;
                    c.member(entry, "property", |c, value| c.string(value).map(drop))?;
                    c.member(entry, "when", |c, value| {
                        let when = c.object(value)?;
                        c.property_count(when, Some(1), Some(1))
                    })
                })
            })?;
        }
        Ok(())
    }
}
