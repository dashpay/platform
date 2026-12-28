use super::run_cost::part;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::{DocumentTypeV0Getters, DocumentTypeV2Getters};
use dpp::data_contract::document_type::{DocumentPropertyType, DocumentTypeRef};
use dpp::data_contract::DataContract;
use dpp::platform_value::Value;
use dpp::version::{OrderCosts, PlatformVersion};
use std::collections::BTreeMap;

/// What makes a stored document take long to go through once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Content {
    pub(super) bytes: u64,
    /// Its properties, the members of its objects and the elements of its lists. Each becomes a value of
    /// its own.
    pub(super) elements: u64,
}

impl Content {
    fn plus(self, other: Self) -> Self {
        Self {
            bytes: self.bytes.saturating_add(other.bytes),
            elements: self.elements.saturating_add(other.elements),
        }
    }

    /// The same if it was sent in so many bytes at most. Each value takes two or more there, and up to
    /// sixteen where it is stored.
    fn within(self, sent: u64) -> Self {
        let elements = self.elements.min(sent / 2);
        Self {
            bytes: self.bytes.min(sent.max(elements.saturating_mul(16))),
            elements,
        }
    }

    pub(super) fn cost(self, passes: u64, costs: &OrderCosts) -> u64 {
        let bytes = self.bytes.saturating_mul(passes) / 1_024;
        let elements = self.elements.saturating_mul(passes) / 100;
        part(bytes, costs.document_kilobyte).saturating_add(part(elements, costs.document_elements))
    }

    /// The most that a document of a type can hold. Its owner sends all that it holds in one transition.
    /// What moderators can change they send one after the other, so there each property has the limit
    /// of a transition for itself. What a block generates is not sent, and only the type limits it.
    pub(super) fn most_of(
        contract: &DataContract,
        document_type: DocumentTypeRef<'_>,
        platform_version: &PlatformVersion,
    ) -> Self {
        let sent = platform_version.system_limits.max_state_transition_size;
        let value = contract.max_document_field_value_size(document_type.name(), platform_version);
        let changeable = document_type.moderator_changeable_fields();
        let (mut own, mut beside) = (Self::default(), Self::default());
        for (name, property) in document_type.properties() {
            let most = most_of(&property.property_type, value.into(), sent).within(sent);
            match changeable.contains(name) {
                true => beside = beside.plus(most),
                false => own = own.plus(most),
            }
        }
        for (path, _) in document_type.generated_from_fields() {
            if let Some(property) = document_type.flattened_properties().get(path) {
                beside = beside.plus(most_of(&property.property_type, value.into(), sent));
            }
        }
        own.within(sent).plus(beside)
    }

    /// The most that a document of any type of a contract can hold.
    pub(super) fn most_in(contract: &DataContract, platform_version: &PlatformVersion) -> Self {
        let types = contract.document_types().values();
        types
            .map(|one| Self::most_of(contract, one.as_ref(), platform_version))
            .fold(Self::default(), |most, one| Self {
                bytes: most.bytes.max(one.bytes),
                elements: most.elements.max(one.elements),
            })
    }

    /// The values in what was sent. Its bytes count with the transition.
    pub(super) fn of_values(data: &BTreeMap<String, Value>) -> Self {
        Self {
            bytes: 0,
            elements: data.values().map(values_in).sum(),
        }
    }
}

/// The most that a property can hold: `value` is the limit for a string or for bytes, and `sent` that for
/// a list without a length.
fn most_of(kind: &DocumentPropertyType, value: u64, sent: u64) -> Content {
    let bytes = |bytes: u64| Content { bytes, elements: 1 };
    match kind {
        DocumentPropertyType::String(sizes) => {
            let characters = sizes.max_length.map(|length| u64::from(length) * 4);
            let most = characters.into_iter().chain(sizes.max_bytes.map(u64::from));
            bytes(most.fold(value, u64::min))
        }
        DocumentPropertyType::ByteArray(sizes) => {
            bytes(sizes.max_size.map_or(value, |size| value.min(size.into())))
        }
        DocumentPropertyType::Object(fields) => {
            let fields = fields.values();
            let each = fields.map(|field| most_of(&field.property_type, value, sent));
            each.fold(bytes(0), Content::plus)
        }
        DocumentPropertyType::TypedArray(list) => {
            let one = most_of(&list.item_type, value, sent);
            let count = u64::from(list.max_items);
            Content {
                bytes: count.saturating_mul(one.bytes),
                elements: count.saturating_mul(one.elements).saturating_add(1),
            }
        }
        DocumentPropertyType::Array(_) | DocumentPropertyType::VariableTypeArray(_) => Content {
            bytes: sent,
            elements: sent,
        },
        DocumentPropertyType::U128 | DocumentPropertyType::I128 => bytes(16),
        DocumentPropertyType::U64
        | DocumentPropertyType::I64
        | DocumentPropertyType::F64
        | DocumentPropertyType::Date => bytes(8),
        DocumentPropertyType::U32
        | DocumentPropertyType::I32
        | DocumentPropertyType::KeyIdWithReference(_) => bytes(4),
        DocumentPropertyType::U16 | DocumentPropertyType::I16 => bytes(2),
        DocumentPropertyType::U8 | DocumentPropertyType::I8 | DocumentPropertyType::Boolean => {
            bytes(1)
        }
        DocumentPropertyType::Identifier | DocumentPropertyType::IdentifierWithReference(_) => {
            bytes(32)
        }
    }
}

fn values_in(value: &Value) -> u64 {
    let inner = match value {
        Value::Array(values) => values.iter().map(values_in).sum(),
        Value::Map(entries) => entries.iter().map(|(_, value)| values_in(value)).sum(),
        _ => 0,
    };
    1 + inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::engine::order_rules::run_cost::usual_limit;
    use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
    use dpp::data_contracts::SystemDataContract;
    use dpp::platform_value::Identifier;
    use dpp::system_data_contracts::load_system_data_contract;
    use serde_json::json;

    fn costs() -> OrderCosts {
        let ordering = PlatformVersion::latest().consensus.ordering;
        ordering.expect("orders").costs
    }

    fn contract(schemas: serde_json::Value) -> DataContract {
        let content = json!({
            "$formatVersion": "1",
            "config": {
                "$formatVersion": "2",
                "moderation": { "moderators": { "$type": "contractOwner" } },
            },
            "id": Identifier::from([1; 32]),
            "ownerId": Identifier::from([2; 32]),
            "version": 1,
            "documentSchemas": schemas,
        });
        DataContract::from_json(content, true, PlatformVersion::latest()).unwrap()
    }

    fn numbers(position: usize, most: u16) -> serde_json::Value {
        json!({
            "type": "array", "maxItems": most, "position": position,
            "items": { "type": "integer", "minimum": 0, "maximum": 200 },
        })
    }

    fn lists(count: usize, more: serde_json::Value) -> serde_json::Value {
        let lists: serde_json::Map<_, _> = (0..count)
            .map(|position| (format!("list{position}"), numbers(position, 1_024)))
            .collect();
        let mut schema = json!({
            "type": "object", "documentsMutable": true, "canBeDeleted": true,
            "properties": lists, "additionalProperties": false,
        });
        for (key, value) in more.as_object().into_iter().flatten() {
            schema[key] = value.clone();
        }
        schema
    }

    fn most(contract: &DataContract, name: &str) -> Content {
        let document_type = contract.document_type_for_name(name).unwrap();
        Content::most_of(contract, document_type, PlatformVersion::latest())
    }

    #[test]
    fn should_take_the_smaller_of_what_a_type_allows_and_what_can_be_sent() {
        let text = |length| json!({ "type": "string", "maxLength": length, "position": 0 });
        let copy = json!({
            "type": "string", "maxLength": 5_000, "position": 1,
            "generatedFrom": {
                "function": "sys.stringTransformations.lowercase", "params": ["text"],
            },
        });
        let texts: serde_json::Map<_, _> = (0..60)
            .map(|position| {
                let mut text = text(5_000);
                text["position"] = position.into();
                (format!("text{position}"), text)
            })
            .collect();
        let object = |properties| json!({ "type": "object", "properties": properties, "additionalProperties": false });
        let contract = contract(json!({
            "small": object(json!({ "text": text(100), "numbers": numbers(1, 30) })),
            "copied": object(json!({ "text": text(5_000), "copy": copy })),
            "texts": object(serde_json::Value::Object(texts)),
            "lists": lists(90, json!({})),
        }));
        let content = |bytes, elements| Content { bytes, elements };
        assert_eq!(most(&contract, "small"), content(430, 32));
        // No string is longer than 5,120 bytes, whatever its type says. A copy is not sent.
        assert_eq!(most(&contract, "copied"), content(3 * 5_120, 3));
        assert_eq!(most(&contract, "texts"), content(65_535, 60));
        // Ninety of 1,024 are more than anybody can send, with two bytes for each number.
        assert_eq!(most(&contract, "lists"), content(90 * 1_024, 32_767));
    }

    /// The members of objects are values like the elements of lists.
    #[test]
    fn should_count_the_members_of_objects() {
        let flags: serde_json::Map<_, _> = (0..90)
            .map(|position| {
                let flag = json!({ "type": "boolean", "position": position });
                (format!("flag{position}"), flag)
            })
            .collect();
        let inner = json!({
            "type": "object", "position": 0, "properties": flags, "additionalProperties": false,
        });
        let note = json!({
            "type": "object", "properties": { "flags": inner }, "additionalProperties": false,
        });
        let contract = contract(json!({ "note": note }));
        let content = most(&contract, "note");
        assert_eq!((content.bytes, content.elements), (90, 91));
        let sent = |count: usize| {
            let flags = (0..count).map(|flag| (Value::Text(flag.to_string()), Value::Bool(true)));
            BTreeMap::from([("flags".to_string(), Value::Map(flags.collect()))])
        };
        assert_eq!(Content::of_values(&sent(90)).elements, 91);
    }

    /// Moderators can send each of the properties that they may change by itself.
    #[test]
    fn should_give_each_property_that_moderators_change_the_limit_for_itself() {
        let names: Vec<_> = (0..80).map(|number| format!("list{number}")).collect();
        let abilities = json!({ "moderatorAbilities": { "changeFields": names } });
        let contract = contract(json!({ "note": lists(90, abilities) }));
        let content = most(&contract, "note");
        assert_eq!((content.bytes, content.elements), (90 * 1_024, 90 * 1_025));
    }

    /// A commitment of a few small properties has to stay an ordinary one, and so has every type of the
    /// contracts that Platform brings along.
    #[test]
    fn should_add_little_to_the_types_that_people_use() {
        let costs = costs();
        let version = PlatformVersion::latest();
        let contract = contract(json!({ "commitment": {
            "type": "object",
            "properties": { "hash": {
                "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32, "position": 0,
            } },
            "required": ["$createdAt", "hash"],
            "additionalProperties": false,
        } }));
        let candidates = version.system_limits.max_choose_first_candidates;
        let all = most(&contract, "commitment").cost(candidates.into(), &costs);
        assert!(all < 1_000, "{all} microseconds for a thousand");

        for system_contract in [
            SystemDataContract::Withdrawals,
            SystemDataContract::MasternodeRewards,
            SystemDataContract::DPNS,
            SystemDataContract::Dashpay,
            SystemDataContract::WalletUtils,
            SystemDataContract::TokenHistory,
            SystemDataContract::KeywordSearch,
            SystemDataContract::DocumentHistory,
            SystemDataContract::AppConnect,
            SystemDataContract::ModerationCharters,
            SystemDataContract::DecisionProposals,
            SystemDataContract::KeyExchange,
        ] {
            let contract = load_system_data_contract(system_contract, version).unwrap();
            for name in contract.document_types().keys() {
                let cost = most(&contract, name).cost(costs.passes_of_a_change.into(), &costs);
                assert!(
                    cost < usual_limit(&costs) / 20,
                    "{name} of {system_contract:?}: {cost}"
                );
            }
        }
    }
}
