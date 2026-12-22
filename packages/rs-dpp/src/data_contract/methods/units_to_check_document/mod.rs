use crate::data_contract::document_type::accessors::{
    DocumentTypeV0Getters, DocumentTypeV2Getters,
};
use crate::data_contract::document_type::permissions::DocumentTypePermissionsGetters;
use crate::data_contract::document_type::schema::validation_schema::pattern_size::PatternSize;
use crate::data_contract::document_type::schema::validation_schema::{
    native_validator_of, times, Extent,
};
use crate::data_contract::document_type::{ContestedIndexFieldMatch, DocumentTypeRef};
use crate::data_contract::DataContract;
use crate::smart_contract::ComputationUnits;
use crate::ProtocolError;
use platform_value::btreemap_extensions::BTreeValueMapPathHelper;
use platform_value::Value;
use platform_version::version::fee::smart_contract::FeeSmartContractSchemaUnits;
use platform_version::version::PlatformVersion;
use std::collections::{BTreeMap, HashMap};

#[cfg(test)]
mod tests;

impl DataContract {
    /// The computation units it costs the code of the contract (protocol version 17) to have the
    /// properties generated that the type generates from others (`generatedFrom`) and a document
    /// with these leaves out.
    pub fn units_to_generate_properties(
        &self,
        document_type: DocumentTypeRef,
        properties: &BTreeMap<String, Value>,
        platform_version: &PlatformVersion,
    ) -> ComputationUnits {
        let for_a_byte = platform_version
            .fee_version
            .smart_contract
            .schema
            .generated_byte;
        document_type
            .generated_from_fields()
            .iter()
            .flat_map(|(_, generated)| generated.property_params())
            .filter_map(|path| {
                let value = properties.get_optional_at_path(path).ok().flatten()?;
                Some(times(value.as_str()?.len(), for_a_byte))
            })
            .fold(0, u64::saturating_add)
    }

    /// The computation units it costs the code of the contract (protocol version 17) to have a
    /// document with these properties, the generated ones included, checked against its type, by
    /// the most work that may take, or some number above `most` if that is more. Nothing is checked
    /// here: what the type refuses or doesn't name costs what is known of it.
    pub fn units_to_check_document(
        &self,
        document_type: DocumentTypeRef,
        properties: &BTreeMap<String, Value>,
        most: ComputationUnits,
        platform_version: &PlatformVersion,
    ) -> Result<ComputationUnits, ProtocolError> {
        let units = &platform_version.fee_version.smart_contract.schema;
        let validator = native_validator_of(
            document_type.json_schema_validator_ref(),
            document_type.declared_in(self.contract_definitions()),
            platform_version,
        )?;
        let for_schema = validator.map_or(0, |validator| {
            validator.units_to_check(&Value::from(properties.clone()), units, most)
        });
        if for_schema > most {
            return Ok(for_schema);
        }
        let for_others = [
            units_to_judge_rules(document_type, properties, units),
            units_to_find_contest(document_type, properties, units),
        ];
        Ok(for_others.into_iter().fold(for_schema, u64::saturating_add))
    }
}

/// The units it costs to judge the rules and conditions of the type (`propertyConstraints`,
/// `immutable`, `retractedWhen`, the `when` of `permissions`): each property one names is looked
/// for among all there are, and read once.
fn units_to_judge_rules(
    document_type: DocumentTypeRef,
    properties: &BTreeMap<String, Value>,
    units: &FeeSmartContractSchemaUnits,
) -> ComputationUnits {
    let for_each =
        u64::from(units.rule_read).saturating_add(times(properties.len(), units.compared));
    let mut to_read: HashMap<&str, u64> = HashMap::new();
    let permissions = document_type.permissions().into_iter();
    let rules = document_type.property_constraints().values();
    rules
        .chain(document_type.immutable_field_conditions().values())
        .chain(document_type.retracted_when())
        .chain(permissions.flat_map(|all| all.rules.values().filter_map(|rule| rule.when.as_ref())))
        .flat_map(|rule| rule.property_reads())
        .fold(0, |sum, (path, _)| {
            let name = path.split('.').next().unwrap_or(path);
            let to_read = to_read.entry(name).or_insert_with(|| {
                let value = properties.get(name);
                value.map_or(0, |value| Extent::of(value).units_to_read(units))
            });
            sum.saturating_add(for_each).saturating_add(*to_read)
        })
}

/// The units it costs to find out whether a document with these properties enters a contest.
fn units_to_find_contest(
    document_type: DocumentTypeRef,
    properties: &BTreeMap<String, Value>,
    units: &FeeSmartContractSchemaUnits,
) -> ComputationUnits {
    let indexes = document_type.indexes().values();
    indexes
        .filter_map(|index| index.contested_index.as_ref())
        .flat_map(|contested| &contested.field_matches)
        .filter_map(|(field, field_match)| {
            let ContestedIndexFieldMatch::Regex(regex) = field_match else {
                return None;
            };
            let value = properties.get_optional_at_path(field).ok().flatten()?;
            let size = PatternSize::of_index_pattern(regex.as_str())?;
            let to_match = size.units_to_match(value.as_str()?, units);
            Some(size.units_to_compile(units).saturating_add(to_match))
        })
        .fold(0, u64::saturating_add)
}
