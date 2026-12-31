//! What a document type built from its typed definition holds of its declaration, and a
//! contract built from definitions of its `$defs`: the definition, and no JSON schema.
//!
//! From protocol version 16 a contract is registered from typed definitions, held as them,
//! and stored as them alone (contract format version 3). The document types of such a
//! contract hold their
//! [`DocumentTypeDefinition`] and the contract its [`SchemaDefinitions`]; the node reads both
//! and never the schema they write back to. A client can still ask for the schema
//! (`DocumentTypeV0Getters::schema`, `DataContractSchemaMethodsV0::schema_defs`): it is
//! written back from the definition the first time it is asked for, and kept.
//!
//! [`written_back`] is the one place a held definition is written back. A node reaches it
//! only where it still answers with schemas: a query without proof returns a contract in
//! format version 1, and an update of a contract stored before protocol version 16, held as
//! schemas, is judged against the schemas of the contract the update carries. Consensus on a
//! contract held as definitions does not reach it, which tests hold with [`write_backs`].
//!
//! Equality compares what is declared: two held definitions are equal when their definitions
//! are, whether or not either has written its schema back.

#[cfg(feature = "json-conversion")]
use crate::data_contract::document_type::array::write_element_constraint_integers_in_one_kind;
use crate::data_contract::document_type::definition::v0::property::Property;
use crate::data_contract::document_type::definition::v0::support::SortedMap;
use crate::data_contract::document_type::definition::{
    DocumentTypeDefinition, DocumentTypeDefinitionV0, SchemaDefinitions,
};
use crate::data_contract::document_type::v2::DocumentTypeV2;
use crate::data_contract::document_type::{DocumentType, DocumentTypeRef};
use crate::data_contract::DefinitionName;
use platform_value::Value;
#[cfg(feature = "json-conversion")]
use platform_version::version::PlatformVersion;
use serde::Serialize;
#[cfg(test)]
use std::cell::Cell;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::OnceLock;

#[cfg(test)]
std::thread_local! {
    static WRITE_BACKS: Cell<u64> = const { Cell::new(0) };
}

/// How many times this thread wrote a held definition back to its schema, a document type's
/// or a contract's `$defs`, since it started. A test reads it before and after what it runs.
#[cfg(test)]
pub(crate) fn write_backs() -> u64 {
    WRITE_BACKS.with(Cell::get)
}

/// Records one write of a held definition back to its schema.
fn record_write_back() {
    #[cfg(test)]
    WRITE_BACKS.with(|count| count.set(count.get() + 1));
}

#[cfg(test)]
std::thread_local! {
    static DEFINITIONS_WRITTEN_BACK: Cell<u64> = const { Cell::new(0) };
}

/// How many times this thread has written a contract's definitions back to `$defs`
/// (`SchemaDefinitions::to_schema_defs`), held or not, since it started: for a test that holds
/// a build to writing them once for the contract, and not once for each of its document types.
#[cfg(test)]
pub(crate) fn definitions_written_back() -> u64 {
    DEFINITIONS_WRITTEN_BACK.with(Cell::get)
}

/// Records one write of a contract's definitions back to `$defs`. Nothing outside tests.
#[cfg(feature = "json-conversion")]
pub(in crate::data_contract::document_type) fn record_definitions_written_back() {
    #[cfg(test)]
    DEFINITIONS_WRITTEN_BACK.with(|count| count.set(count.get() + 1));
}

/// `declared`, a definition or one of its properties, as the schema it declares: what
/// [`DocumentTypeDefinition::to_schema`] writes, without holding the schema to the depth a
/// protocol version registers, which a held definition was held to when it was built. A
/// definition writes unless it nests deeper than one decodes, which no held definition does:
/// each was decoded, read from a schema, or held to writing back when its document type was
/// built.
///
/// Written in every build of this crate, whatever its features: a contract read back from
/// state stored as definitions answers a caller that asks for a schema with the same schema
/// in each of them, and never with an empty one.
fn written_back<T: Serialize>(declared: &T) -> Value {
    serde_json::to_value(declared)
        .map(Value::from)
        .unwrap_or(Value::Null)
}

/// The definition a document type was built from, with the schema it writes back to once
/// something asks for it. The definition is held apart from the document type, which is no
/// larger for holding one.
#[derive(Clone)]
pub struct HeldDefinition {
    definition: Box<DocumentTypeDefinition>,
    written_back: OnceLock<Value>,
}

impl HeldDefinition {
    /// Holds `definition`, with no schema written. Only this crate holds one: a definition
    /// that was decoded, read from a schema, or held to writing back when its document type was
    /// built, so that [`written_back`] always writes it. A definition built by hand may nest
    /// deeper than one serializes, which would write back as no schema at all.
    pub(in crate::data_contract) fn new(definition: DocumentTypeDefinition) -> Self {
        Self {
            definition: Box::new(definition),
            written_back: OnceLock::new(),
        }
    }

    /// The definition held.
    pub fn definition(&self) -> &DocumentTypeDefinition {
        &self.definition
    }

    /// The definition held, without the schema written back.
    pub fn into_definition(self) -> DocumentTypeDefinition {
        *self.definition
    }

    /// The schema the definition declares, written back on first use and kept.
    pub fn schema(&self) -> &Value {
        self.written_back.get_or_init(|| {
            record_write_back();
            written_back(self.definition.as_ref())
        })
    }

    /// Whether the schema was written back.
    pub fn is_written_back(&self) -> bool {
        self.written_back.get().is_some()
    }

    /// The schema the definition declares, the one kept when it was written back already.
    pub fn into_schema(self) -> Value {
        match self.written_back.into_inner() {
            Some(schema) => schema,
            None => {
                record_write_back();
                written_back(self.definition.as_ref())
            }
        }
    }
}

/// Equal when the definitions are: the schema written back is a cache of the definition.
impl PartialEq for HeldDefinition {
    fn eq(&self, other: &Self) -> bool {
        self.definition == other.definition
    }
}

/// Prints the definition alone, so a document type prints the same whether or not its schema
/// was written back.
impl fmt::Debug for HeldDefinition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("HeldDefinition")
            .field(&self.definition)
            .finish()
    }
}

/// The definitions a contract's document types refer to (`$defs`), typed, with the `$defs`
/// they write back to once something asks for them.
#[derive(Clone)]
pub struct HeldSchemaDefinitions {
    definitions: SchemaDefinitions,
    written_back: OnceLock<BTreeMap<DefinitionName, Value>>,
}

impl HeldSchemaDefinitions {
    /// Holds `definitions`, with no `$defs` written. Only this crate holds them, as it alone
    /// holds a document type's definition ([`HeldDefinition::new`]).
    pub(in crate::data_contract) fn new(definitions: SchemaDefinitions) -> Self {
        Self {
            definitions,
            written_back: OnceLock::new(),
        }
    }

    /// The definitions held.
    pub fn definitions(&self) -> &SchemaDefinitions {
        &self.definitions
    }

    /// The definitions held, without the `$defs` written back.
    pub fn into_definitions(self) -> SchemaDefinitions {
        self.definitions
    }

    /// The `$defs` the definitions declare, written back on first use and kept.
    pub fn schema_defs(&self) -> &BTreeMap<DefinitionName, Value> {
        self.written_back.get_or_init(|| self.write_back())
    }

    /// The `$defs` the definitions declare, those kept when they were written back already.
    pub fn into_schema_defs(self) -> BTreeMap<DefinitionName, Value> {
        match self.written_back.get() {
            Some(_) => self.written_back.into_inner().unwrap_or_default(),
            None => self.write_back(),
        }
    }

    /// Whether the `$defs` were written back.
    pub fn is_written_back(&self) -> bool {
        self.written_back.get().is_some()
    }

    fn write_back(&self) -> BTreeMap<DefinitionName, Value> {
        record_write_back();
        let SchemaDefinitions::V0(definitions) = &self.definitions;
        definitions
            .iter()
            .map(|(name, property)| (name.to_string(), written_back(property)))
            .collect()
    }
}

/// Equal when the definitions are: the `$defs` written back are a cache of them.
impl PartialEq for HeldSchemaDefinitions {
    fn eq(&self, other: &Self) -> bool {
        self.definitions == other.definitions
    }
}

/// Prints the definitions alone, so a contract prints the same whether or not its `$defs`
/// were written back.
impl fmt::Debug for HeldSchemaDefinitions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("HeldSchemaDefinitions")
            .field(&self.definitions)
            .finish()
    }
}

/// A contract's `$defs` as the contract holds them: the JSON schemas of a contract built from
/// schemas, or the typed definitions of a contract built from definitions. Never both, so a
/// reader cannot take one form for the other.
#[derive(Debug, Clone, PartialEq)]
pub enum HeldSchemaDefs {
    /// The `$defs` as JSON schemas, by name.
    Schemas(BTreeMap<DefinitionName, Value>),
    /// The `$defs` as typed definitions.
    Definitions(HeldSchemaDefinitions),
}

impl HeldSchemaDefs {
    /// The `$defs` as JSON schemas: those held, or those the typed definitions write back to,
    /// written on first use and kept.
    pub fn schema_defs(&self) -> &BTreeMap<DefinitionName, Value> {
        match self {
            HeldSchemaDefs::Schemas(schema_defs) => schema_defs,
            HeldSchemaDefs::Definitions(held) => held.schema_defs(),
        }
    }

    /// The `$defs` as JSON schemas, owned: those held, or those the typed definitions write
    /// back to.
    pub fn into_schema_defs(self) -> BTreeMap<DefinitionName, Value> {
        match self {
            HeldSchemaDefs::Schemas(schema_defs) => schema_defs,
            HeldSchemaDefs::Definitions(held) => held.into_schema_defs(),
        }
    }

    /// The `$defs` as typed definitions, `None` for a contract that holds them as schemas.
    pub fn definitions(&self) -> Option<&SchemaDefinitions> {
        match self {
            HeldSchemaDefs::Schemas(_) => None,
            HeldSchemaDefs::Definitions(held) => Some(held.definitions()),
        }
    }
}

impl From<BTreeMap<DefinitionName, Value>> for HeldSchemaDefs {
    fn from(schema_defs: BTreeMap<DefinitionName, Value>) -> Self {
        HeldSchemaDefs::Schemas(schema_defs)
    }
}

impl HeldSchemaDefs {
    /// The `$defs` of a contract held as typed definitions, `definitions`. Only this crate
    /// holds them, as it alone holds a document type's definition ([`HeldDefinition::new`]).
    pub(in crate::data_contract) fn of_definitions(definitions: SchemaDefinitions) -> Self {
        HeldSchemaDefs::Definitions(HeldSchemaDefinitions::new(definitions))
    }
}

/// A contract's `$defs` in the form the contract holds them: nothing for a contract without
/// any, JSON schemas for a contract built from schemas, typed definitions for one built from
/// definitions. What reads a document type's own declaration reads the `$defs` it refers to
/// from here, so a contract held as definitions is read with no schema written back.
#[derive(Debug, Clone, Copy)]
pub enum ContractSchemaDefinitions<'a> {
    /// The contract declares no `$defs`.
    None,
    /// The `$defs` as JSON schemas, by name.
    Schemas(&'a BTreeMap<DefinitionName, Value>),
    /// The `$defs` as typed definitions.
    Definitions(&'a HeldSchemaDefinitions),
}

impl<'a> ContractSchemaDefinitions<'a> {
    /// The `$defs` of a contract, in the form it holds them.
    pub fn of_held(held: Option<&'a HeldSchemaDefs>) -> Self {
        match held {
            None => ContractSchemaDefinitions::None,
            Some(HeldSchemaDefs::Schemas(schema_defs)) => {
                ContractSchemaDefinitions::Schemas(schema_defs)
            }
            Some(HeldSchemaDefs::Definitions(held)) => ContractSchemaDefinitions::Definitions(held),
        }
    }

    /// The `$defs` of a contract that holds them as JSON schemas, if it declares any.
    pub fn of_schema_defs(schema_defs: Option<&'a BTreeMap<DefinitionName, Value>>) -> Self {
        match schema_defs {
            Some(schema_defs) => ContractSchemaDefinitions::Schemas(schema_defs),
            None => ContractSchemaDefinitions::None,
        }
    }

    /// The `$defs` as JSON schemas: those held, or those the typed definitions write back to,
    /// written on first use and kept by the contract. For a reader of schemas.
    pub fn schema_defs(self) -> Option<&'a BTreeMap<DefinitionName, Value>> {
        match self {
            ContractSchemaDefinitions::None => None,
            ContractSchemaDefinitions::Schemas(schema_defs) => Some(schema_defs),
            ContractSchemaDefinitions::Definitions(held) => Some(held.schema_defs()),
        }
    }

    /// The `$defs` as typed definitions, `None` where the contract declares none. `Err` where
    /// it holds them as JSON schemas, which a reader of definitions cannot read.
    pub fn typed(self) -> Result<Option<&'a SchemaDefinitions>, HeldAsSchemas> {
        match self {
            ContractSchemaDefinitions::None => Ok(None),
            ContractSchemaDefinitions::Definitions(held) => Ok(Some(held.definitions())),
            ContractSchemaDefinitions::Schemas(_) => Err(HeldAsSchemas),
        }
    }
}

/// A contract's `$defs` are held as JSON schemas, where typed definitions were asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeldAsSchemas;

/// What a document type's declaration is read from, with the `$defs` of its contract: the
/// JSON schema and the `$defs` as schemas, or the typed definition and the contract's
/// definitions. One reader takes either, so a type held as a definition is read from it.
#[derive(Debug, Clone, Copy)]
pub(crate) enum DeclaredRef<'a> {
    /// The type's JSON schema and the contract's `$defs`.
    Schema {
        /// The document type's schema.
        schema: &'a Value,
        /// The contract's `$defs`, by name.
        schema_defs: Option<&'a BTreeMap<DefinitionName, Value>>,
    },
    /// The type's typed definition and the contract's definitions.
    Definition {
        /// The document type's definition.
        definition: &'a DocumentTypeDefinitionV0,
        /// The contract's definitions, by name.
        definitions: Option<&'a SortedMap<Property>>,
    },
}

impl DocumentTypeV2 {
    /// The typed definition the type was built from, `None` for a type built from a schema.
    pub fn definition(&self) -> Option<&DocumentTypeDefinition> {
        self.definition.as_ref().map(HeldDefinition::definition)
    }

    /// Whether the type holds a definition whose schema something asked for, so that it was
    /// written back. Never the case for a type built from a schema.
    pub fn has_written_back_schema(&self) -> bool {
        self.definition
            .as_ref()
            .is_some_and(HeldDefinition::is_written_back)
    }
}

impl DocumentType {
    /// The typed definition the type was built from, `None` for a type built from a schema.
    pub fn definition(&self) -> Option<&DocumentTypeDefinition> {
        self.as_ref().definition()
    }

    /// Whether the type holds a definition whose schema something asked for, so that it was
    /// written back. Never the case for a type built from a schema.
    pub fn has_written_back_schema(&self) -> bool {
        match self {
            DocumentType::V0(_) | DocumentType::V1(_) => false,
            DocumentType::V2(v2) => v2.has_written_back_schema(),
        }
    }

    /// The type holding a JSON schema and no typed definition: itself when it was built from
    /// a schema, and otherwise the same type with the schema its definition writes back to in
    /// the definition's place, as a type built from a definition held it before contracts
    /// were stored as definitions.
    pub fn into_schema_holding(self) -> Self {
        match self {
            DocumentType::V2(mut v2) => {
                if let Some(held) = v2.definition.take() {
                    v2.schema = held.into_schema();
                }
                DocumentType::V2(v2)
            }
            document_type => document_type,
        }
    }
}

impl DocumentType {
    /// Whether the two are the same document type, whichever form each holds its declaration
    /// in. Two types that both hold a schema, or both a definition, are compared as they are
    /// (`==`). Of a type holding a schema and one holding a definition, the schema is read as
    /// a definition ([`DocumentTypeDefinition::try_from_schema`]) and the two compared with
    /// it: a schema that does not read is no definition's. Nothing is written back.
    ///
    /// A type built from a schema keeps the constraints of a typed array's elements
    /// (`minimum`, `maximum`, `enum`) as the values the schema holds, and one built from a
    /// definition as the values a definition gives, which may be the same number in another
    /// kind of integer: a schema may hold the `minimum` of unsigned elements as a signed 1.
    /// Of a type holding a schema and one holding a definition, those constraints are
    /// compared as the numbers they are ([`Self::with_element_constraint_integers_in_one_kind`]).
    ///
    /// Compiled with the `json-conversion` feature, which reads a schema as a definition: a
    /// build without it cannot tell two forms apart, and has no answer to give.
    #[cfg(feature = "json-conversion")]
    pub fn declares_the_same_as(&self, other: &Self, platform_version: &PlatformVersion) -> bool {
        // The two as they are first, which settles every pair but one whose typed arrays'
        // constraints are written in two kinds of integer
        let same = |held_as_definition: &Self, read_as_definition: Self| {
            *held_as_definition == read_as_definition
                || held_as_definition
                    .clone()
                    .with_element_constraint_integers_in_one_kind()
                    == read_as_definition.with_element_constraint_integers_in_one_kind()
        };
        match (self.definition(), other.definition()) {
            (Some(_), Some(_)) | (None, None) => self == other,
            (Some(_), None) => other
                .holding_its_definition(platform_version)
                .is_some_and(|other| same(self, other)),
            (None, Some(_)) => self
                .holding_its_definition(platform_version)
                .is_some_and(|this| same(other, this)),
        }
    }

    /// This type with every integer among the constraints of its typed arrays' elements in
    /// one kind ([`write_element_constraint_integers_in_one_kind`]). Nothing reads that kind,
    /// so two types equal in this form are the same document type to a node and to a client.
    /// It is a form to compare, not one to build documents with or to store.
    #[cfg(feature = "json-conversion")]
    pub(in crate::data_contract) fn with_element_constraint_integers_in_one_kind(mut self) -> Self {
        let (properties, flattened_properties) = match &mut self {
            DocumentType::V0(v0) => (&mut v0.properties, &mut v0.flattened_properties),
            DocumentType::V1(v1) => (&mut v1.properties, &mut v1.flattened_properties),
            DocumentType::V2(v2) => (&mut v2.properties, &mut v2.flattened_properties),
        };
        write_element_constraint_integers_in_one_kind(properties.values_mut());
        write_element_constraint_integers_in_one_kind(flattened_properties.values_mut());
        self
    }

    /// This type, which holds a schema, holding the definition its schema reads as in the
    /// schema's place. `None` for a schema that does not read as a definition.
    #[cfg(feature = "json-conversion")]
    pub(in crate::data_contract) fn holding_its_definition(
        &self,
        platform_version: &PlatformVersion,
    ) -> Option<Self> {
        self.as_ref().holding_its_definition(platform_version)
    }
}

impl<'a> DocumentTypeRef<'a> {
    /// The typed definition the type was built from, `None` for a type built from a schema.
    pub fn definition(self) -> Option<&'a DocumentTypeDefinition> {
        match self {
            DocumentTypeRef::V0(_) | DocumentTypeRef::V1(_) => None,
            DocumentTypeRef::V2(v2) => v2.definition(),
        }
    }

    /// This type, which holds a schema, as a type of its own holding the definition its
    /// schema reads as in the schema's place. `None` for a schema that does not read as a
    /// definition.
    #[cfg(feature = "json-conversion")]
    pub(in crate::data_contract) fn holding_its_definition(
        self,
        platform_version: &PlatformVersion,
    ) -> Option<DocumentType> {
        let definition =
            DocumentTypeDefinition::try_from_schema(self.schema_lent(), platform_version).ok()?;
        let mut v2: DocumentTypeV2 = match self {
            DocumentTypeRef::V0(v0) => v0.clone().into(),
            DocumentTypeRef::V1(v1) => v1.clone().into(),
            DocumentTypeRef::V2(v2) => v2.clone(),
        };
        v2.schema = Value::Null;
        v2.definition = Some(HeldDefinition::new(definition));
        Some(DocumentType::V2(v2))
    }

    /// The typed definition the type holds, with the schema it writes back to once asked for.
    /// `None` for a type built from a schema.
    pub(in crate::data_contract) fn held_definition(self) -> Option<&'a HeldDefinition> {
        match self {
            DocumentTypeRef::V0(_) | DocumentTypeRef::V1(_) => None,
            DocumentTypeRef::V2(v2) => v2.definition.as_ref(),
        }
    }

    /// The JSON schema of the type, lent for as long as the type is: the one it was built
    /// from, or the one its typed definition writes back to, written on first use and kept.
    pub(in crate::data_contract) fn schema_lent(self) -> &'a Value {
        match self {
            DocumentTypeRef::V0(v0) => &v0.schema,
            DocumentTypeRef::V1(v1) => &v1.schema,
            DocumentTypeRef::V2(v2) => match &v2.definition {
                Some(held) => held.schema(),
                None => &v2.schema,
            },
        }
    }

    /// What the type's declaration is read from, in a contract whose `$defs` are
    /// `contract_definitions`: the type's definition and the contract's, where the type holds
    /// a definition and the contract its `$defs` as definitions (or none), with nothing
    /// written back; otherwise the type's schema and the contract's `$defs` as schemas, a
    /// held definition written back to them. Every contract a node builds or loads is of one
    /// form, so it takes the second only for a contract of schemas.
    pub(in crate::data_contract) fn declared_in(
        self,
        contract_definitions: ContractSchemaDefinitions<'a>,
    ) -> DeclaredRef<'a> {
        if let (Some(DocumentTypeDefinition::V0(definition)), Ok(definitions)) =
            (self.definition(), contract_definitions.typed())
        {
            return DeclaredRef::Definition {
                definition,
                definitions: definitions.map(|SchemaDefinitions::V0(definitions)| definitions),
            };
        }
        DeclaredRef::Schema {
            schema: self.schema_lent(),
            schema_defs: contract_definitions.schema_defs(),
        }
    }
}

#[cfg(all(test, feature = "json-conversion"))]
mod tests {
    use super::*;
    use crate::version::PlatformVersion;
    use platform_value::platform_value;

    fn definition(max_length: u32) -> DocumentTypeDefinition {
        let schema = platform_value!({
            "type": "object",
            "properties": {
                "a": { "type": "string", "maxLength": max_length, "position": 0 }
            },
            "additionalProperties": false
        });
        DocumentTypeDefinition::try_from_schema(&schema, PlatformVersion::latest())
            .expect("expected the schema to read as a definition")
    }

    #[test]
    fn should_write_a_held_definition_back_once_and_keep_it() {
        let platform_version = PlatformVersion::latest();
        let held = HeldDefinition::new(definition(10));
        let before = write_backs();
        let written = held.schema().clone();
        assert_eq!(write_backs(), before + 1);
        assert_eq!(held.schema(), &written);
        assert_eq!(held.clone().schema(), &written);
        assert_eq!(held.clone().into_schema(), written);
        assert_eq!(write_backs(), before + 1);
        assert_eq!(
            written,
            held.definition()
                .to_schema(platform_version)
                .expect("expected the definition to write")
        );
    }

    #[test]
    fn should_compare_held_definitions_by_what_they_declare() {
        let written = HeldDefinition::new(definition(10));
        written.schema();
        let unwritten = HeldDefinition::new(definition(10));
        assert_eq!(written, unwritten);
        assert_eq!(format!("{written:?}"), format!("{unwritten:?}"));
        assert_ne!(written, HeldDefinition::new(definition(11)));
    }

    #[test]
    fn should_write_held_schema_definitions_back_once_and_compare_by_definitions() {
        let platform_version = PlatformVersion::latest();
        let schema_defs = |max_length: u32| {
            BTreeMap::from([(
                "name".to_string(),
                platform_value!({ "type": "string", "maxLength": max_length }),
            )])
        };
        let definitions = |max_length: u32| {
            SchemaDefinitions::try_from_schema_defs(&schema_defs(max_length), platform_version)
                .expect("expected the $defs to read as definitions")
        };
        let held = HeldSchemaDefinitions::new(definitions(10));
        let written = definitions(10)
            .to_schema_defs(platform_version)
            .expect("expected the definitions to write");
        let before = write_backs();
        assert_eq!(held.schema_defs(), &written);
        assert_eq!(held.schema_defs(), &written);
        assert_eq!(held.clone().into_schema_defs(), written);
        assert_eq!(write_backs(), before + 1);
        assert_eq!(
            HeldSchemaDefinitions::new(definitions(10)).into_schema_defs(),
            written
        );
        assert_eq!(held, HeldSchemaDefinitions::new(definitions(10)));
        assert_ne!(held, HeldSchemaDefinitions::new(definitions(11)));
    }
}
