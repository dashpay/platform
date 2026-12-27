//! A document type as its author declares it, typed: its properties, indexes, flags, rules and
//! references, and nothing a node derives from them.
//!
//! An author writes a document type as a document schema, a JSON object. A
//! [`DocumentTypeDefinition`] holds the same declaration with one typed field per keyword, so
//! that it can be carried and compared without the JSON it came from:
//!
//! * [`DocumentTypeDefinition::try_from_schema`] reads a document schema into it. This is the
//!   translation a client does. It holds a schema to the shape of the grammar only: every
//!   keyword it knows, each with a value of the kind the keyword takes, a name being one of
//!   the names the keyword has (a `format` is one of the ten the document validator knows).
//!   Whether the document type the keywords describe is one a network admits is not decided
//!   here. A schema reads only as a definition that writes it back: the reading ends by writing
//!   the definition and comparing, keyword for keyword, so no schema is ever read as a
//!   definition that says something else.
//! * [`DocumentTypeDefinition::to_schema`] writes the document schema back, keyword for
//!   keyword.
//! * Its bytes ([`PlatformSerializable`], [`PlatformDeserializableUntrusted`]) are those of the
//!   platform bincode configuration. A keyword left out takes one bit, and a definition has one
//!   form as bytes: a name is never written twice, an integer and a number are written one way
//!   ([`v0::support`]), and nesting is bounded ([`v0::nested`]). What does not decode does not
//!   encode either, and is neither read from a schema nor written as one. Decoding takes the
//!   bytes a definition encodes to and no others: the platform bincode configuration also reads
//!   a small integer from a longer form, which decoding here refuses.
//!
//!   That last check belongs to the decoders of [`PlatformDeserializableUntrusted`], which see
//!   the bytes whole. The `bincode` decoders the types also have (`DecodeUntrusted` and the
//!   rest) hold a definition to everything else, and read a longer form of an integer as any
//!   `bincode` decoder does: a format that holds a definition inside its own bytes decodes it
//!   through those, and holds its own bytes to one form at its own boundary.
//!
//!   Decoding bounds how deep a definition nests, not how large it is: no decoder here has a
//!   size limit, the platform bincode configuration having none. What bounds the bytes is
//!   whoever hands them over, as the size of a state transition bounds what it carries.
//!
//! Read a schema through [`DocumentTypeDefinition::try_from_schema`], which bounds how deep it
//! nests before reading it. The types also read from any `serde` source, as their keywords say;
//! that reading visits a value as deep as it nests, so it is for values of a known depth.
//!
//! The definition says only what the author wrote. It keeps the order of every map of names, a
//! property's `position`, and each keyword as it was given, defaults not filled in: two
//! definitions are equal exactly when they declare the same keywords with the same values.
//!
//! # What it reads, against what registration admits
//!
//! The definition reads every document schema registration admits at the protocol version it is
//! given, and writes it back, with these exceptions, each a schema registration admits and a
//! definition does not hold:
//!
//! * What registration checks for its shape and reads no further. An entry of `$defs` no
//!   property refers to, a keyword beside a `$ref`: the schema check takes a value of the right
//!   kind there (any string for a `format`, a length written with a fraction), no document type
//!   compiles it, and the definition holds it to the grammar like the rest, since it carries the
//!   grammar and nothing else. That a schema compiles to the same document type with or without
//!   a value does not make it one registration admits: the `position` of an object's member is
//!   compiled by none and read by registration's check of member order, and the definition
//!   reads every position that check admits.
//! * A key registration passes over, in the two places it reads a schema and skips what it
//!   does not know: a `contains`, and the schema of a system property such as `$createdAt`.
//! * A `contains` inside a `contains`, or a list inside a list of literals, nested deeper than
//!   [`MAX_DEFINITION_DEPTH`](v0::nested::MAX_DEFINITION_DEPTH).
//! * `"type": "integer"` for a value the document type stores: a property, a member of an
//!   object, an element of a typed array. A definition names the integer type the value is
//!   stored as (`u8` to `i64`), where a schema of protocol version 15 and below said
//!   `integer` and left the type to its bounds and to the contract's `sizedIntegerTypes`.
//!   The schema parser still reads such a schema, for the contracts a node keeps as JSON
//!   schemas; the reader here refuses it, saying the type to name, and
//!   [`DataContract::naming_integer_types`](crate::data_contract::DataContract::naming_integer_types)
//!   rewrites a contract written before into one that names them. Inside a `contains`, which
//!   stores nothing, `integer` is read as it is.
//!
//! A protocol version before 15 also admitted what the document meta-schemas admitted and
//! registration no longer does (a `contains` of `true`); such a schema is read by the parser of
//! its version, not as a definition. What a stored contract with any of these becomes when
//! contracts are migrated to definitions is for that migration to decide, and must not be an
//! error while a block executes.
//!
//! In the other direction the definition reads schemas registration refuses: it holds a keyword
//! to the type of its value, and registration's rules (how many, which together, what a name
//! refers to) are not its to apply.
//!
//! Tests hold both the rule and its exceptions: the contract corpus, and generated changes to
//! document types that use every keyword (`native_schema/tests.rs`, where the checks of
//! registration live).
//!
//! # How the grammar grows
//!
//! A keyword added to the grammar is appended, not put in a copy of the grammar: it is an
//! optional keyword at the end of its group, where it takes the next bit of the group's mask
//! (every group writes a mask, one without optional keywords too), and a name, a code or a
//! variant goes at the end of its type. Bytes written before it existed decode as they did, so
//! one set of types holds every definition, and the rules that check a definition are written
//! against that one set. The other way, a generation for each keyword, would copy every type
//! that holds the changed one, up to the document type.
//!
//! What this asks:
//!
//! * **Nothing moves.** A keyword, a name, a code or a variant keeps its position and the type
//!   of its value for good, and is never removed. One no longer wanted is refused in new
//!   contracts from a protocol version on, and still decodes. A test pins every position
//!   (`v0/layout.rs`). Until a protocol version that carries definitions has shipped (released
//!   as stable, or activated on testnet or mainnet, whichever comes first) the grammar may still
//!   change in place.
//! * **A keyword is available from a protocol version.** A node knows every keyword its build
//!   has, whichever version is in force. One added after the first version that carries
//!   definitions must say the version it is available from, and below that version a node must
//!   refuse it as a node built before the keyword existed does: as bytes that do not decode, and
//!   as a keyword the grammar does not have. Nodes of both builds run side by side until the
//!   version is in force and must give the same bytes the same answer. Every keyword here,
//!   `permissions` included, is available from that first version, protocol version 16, whose
//!   tables select `try_from_definition` 1; generation 0, which no protocol version selects,
//!   refuses a definition declaring `permissions` on every read, as a keyword it does not read.
//!   Decoding takes no version today: a node decodes `permissions` whichever version is in
//!   force, and the generation building the definition decides whether it is admitted.
//! * **A group holds at most 64 optional keywords**, the bits of its mask.
//!
//! The form still carries a generation, the variant of [`DocumentTypeDefinition`], for what
//! appending can not do: a keyword whose value changes shape, a group grown past its mask,
//! another layout of the bytes. Generation 0 is in [`v0`].
//!
//! From protocol version 16 contract create and update transitions carry definitions (contract
//! format version 3), and document types are registered from them. From the same version a
//! contract is stored as its definitions, the contracts stored before it are rewritten as
//! definitions where that leaves them unchanged, and query responses give a contract held as
//! definitions in that format. A contract the rewrite keeps as stored still holds schemas.

#[cfg(any(feature = "validation", feature = "json-conversion"))]
mod expanded_size;
pub mod v0;
#[cfg(any(feature = "validation", feature = "json-conversion"))]
pub use expanded_size::expanded_definitions_size;
#[cfg(feature = "validation")]
pub use expanded_size::first_expanded_definitions_size_error;
#[cfg(feature = "json-conversion")]
mod written_depth;

#[cfg(feature = "json-conversion")]
use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
#[cfg(feature = "json-conversion")]
use crate::data_contract::document_type::held_definition::record_definitions_written_back;
#[cfg(feature = "json-conversion")]
use crate::data_contract::document_type::property::{integer_type_bounds_gave, integer_type_names};
#[cfg(feature = "json-conversion")]
use crate::data_contract::document_type::DocumentType;
#[cfg(feature = "json-conversion")]
use crate::data_contract::errors::DataContractError;
#[cfg(feature = "json-conversion")]
use crate::data_contract::DefinitionName;
#[cfg(feature = "json-conversion")]
use crate::serialization::JsonSafeFields;
use crate::serialization::PlatformDeserializableUntrusted;
#[cfg(doc)]
use crate::serialization::PlatformSerializable;
use crate::ProtocolError;
use bincode::enc::write::Writer;
use bincode::error::EncodeError;
use bincode::{BorrowDecodeUntrusted, Decode, DecodeUntrusted, Encode};
use derive_more::From;
use platform_serialization::PLATFORM_BINCODE_CONFIG;
use platform_serialization_derive::PlatformSerialize;
#[cfg(feature = "json-conversion")]
use platform_value::Value;
use platform_version::version::feature_initial_protocol_versions::CONTRACT_DEFINITIONS_INITIAL_PROTOCOL_VERSION;
#[cfg(feature = "json-conversion")]
use platform_version::version::PlatformVersion;
use platform_version::version::ProtocolVersion;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
use v0::property::Property;
#[cfg(feature = "json-conversion")]
use v0::property::{ValueType, ValueTypes};
use v0::support::{OrderedMap, SortedMap};
pub use v0::DocumentTypeDefinitionV0;
#[cfg(feature = "json-conversion")]
use written_depth::written_depth;

/// A document type as its author declares it. See the module documentation.
#[derive(Debug, Clone, PartialEq, Encode, Decode, DecodeUntrusted, From, PlatformSerialize)]
#[cfg_attr(test, derive(strum::VariantNames))]
#[platform_serialize(unversioned)]
pub enum DocumentTypeDefinition {
    /// Generation 0.
    V0(DocumentTypeDefinitionV0),
}

/// The definitions of a contract (`$defs`) as their author declares them: the property schemas
/// its document types refer to by name.
#[derive(Debug, Clone, PartialEq, Encode, Decode, DecodeUntrusted, From, PlatformSerialize)]
#[cfg_attr(test, derive(strum::VariantNames))]
#[platform_serialize(unversioned)]
pub enum SchemaDefinitions {
    /// Generation 0.
    V0(SortedMap<Property>),
}

impl DocumentTypeDefinition {
    /// The first protocol version every keyword and name the definition declares is available
    /// from: [`CONTRACT_DEFINITIONS_INITIAL_PROTOCOL_VERSION`], or the later version a name it
    /// uses was appended at (see "How the grammar grows" above). A transition carrying it is not
    /// active before that version, as software that predates the name cannot decode it.
    pub fn initial_protocol_version(&self) -> ProtocolVersion {
        match self {
            DocumentTypeDefinition::V0(definition) => definition
                .properties
                .iter()
                .map(|(_, property)| property.initial_protocol_version())
                .fold(
                    CONTRACT_DEFINITIONS_INITIAL_PROTOCOL_VERSION,
                    ProtocolVersion::max,
                ),
        }
    }
}

impl SchemaDefinitions {
    /// [`DocumentTypeDefinition::initial_protocol_version`] for the definitions a contract's
    /// document types refer to.
    pub fn initial_protocol_version(&self) -> ProtocolVersion {
        match self {
            SchemaDefinitions::V0(definitions) => definitions
                .iter()
                .map(|(_, property)| property.initial_protocol_version())
                .fold(
                    CONTRACT_DEFINITIONS_INITIAL_PROTOCOL_VERSION,
                    ProtocolVersion::max,
                ),
        }
    }
}

/// Decodes a `T` from the start of `data` with the untrusted decoder, and holds the bytes read
/// to the one form `T` is written in: those it encodes to. The platform bincode configuration
/// reads an integer below 251 from one byte and from longer forms alike (a generation, a
/// length, a mask of keywords), so bytes can decode that no definition encodes to; a caller
/// that compares, hashes or signs the bytes must not be handed a definition they are not the
/// bytes of.
fn decode_in_one_form<T>(data: &[u8]) -> Result<(T, usize), ProtocolError>
where
    T: Encode + for<'de> BorrowDecodeUntrusted<'de, ()>,
{
    let name = std::any::type_name::<T>();
    let (value, consumed) =
        bincode::borrow_decode_from_slice_untrusted::<T, _>(data, PLATFORM_BINCODE_CONFIG)
            .map_err(|error| {
                ProtocolError::PlatformDeserializationError(format!(
                    "unable to deserialize {name}: {error}"
                ))
            })?;
    ensure_read_from_its_own_bytes(&value, data.get(..consumed).unwrap_or_default())?;
    Ok((value, consumed))
}

/// Refuses `value` unless `bytes`, the bytes it was decoded from, are the bytes it encodes to
/// with the platform bincode configuration: the one form of a value [`decode_in_one_form`]
/// holds a definition to. A format that holds definitions inside its own bytes calls this at
/// its own boundary, with the bytes it decoded whole.
pub(crate) fn ensure_read_from_its_own_bytes<T: Encode>(
    value: &T,
    bytes: &[u8],
) -> Result<(), ProtocolError> {
    if encodes_to(value, bytes) {
        Ok(())
    } else {
        Err(ProtocolError::PlatformDeserializationError(format!(
            "unable to deserialize {}: its bytes are not the ones it is written as",
            std::any::type_name::<T>()
        )))
    }
}

/// Whether `value` encodes to exactly `bytes` with the platform bincode configuration. Written
/// again, against the bytes: nothing is sized or kept. What decoded encodes, so the writing
/// fails only where a byte differs.
pub(crate) fn encodes_to<T: Encode>(value: &T, bytes: &[u8]) -> bool {
    let mut read = MatchingBytes { left: bytes };
    bincode::encode_into_writer(value, &mut read, PLATFORM_BINCODE_CONFIG).is_ok()
        && read.left.is_empty()
}

/// A writer that takes the bytes it holds, in order, and nothing else.
struct MatchingBytes<'a> {
    left: &'a [u8],
}

impl Writer for MatchingBytes<'_> {
    fn write(&mut self, bytes: &[u8]) -> Result<(), EncodeError> {
        match self.left.strip_prefix(bytes) {
            Some(left) => {
                self.left = left;
                Ok(())
            }
            None => Err(EncodeError::Other(
                "the bytes written are not the bytes read",
            )),
        }
    }
}

impl PlatformDeserializableUntrusted for DocumentTypeDefinition {
    fn deserialize_from_bytes_untrusted_with_bytes_len(
        data: &[u8],
    ) -> Result<(Self, usize), ProtocolError> {
        decode_in_one_form(data)
    }

    fn deserialize_from_bytes_untrusted_no_limit_with_bytes_len(
        data: &[u8],
    ) -> Result<(Self, usize), ProtocolError> {
        decode_in_one_form(data)
    }
}

impl PlatformDeserializableUntrusted for SchemaDefinitions {
    fn deserialize_from_bytes_untrusted_with_bytes_len(
        data: &[u8],
    ) -> Result<(Self, usize), ProtocolError> {
        decode_in_one_form(data)
    }

    fn deserialize_from_bytes_untrusted_no_limit_with_bytes_len(
        data: &[u8],
    ) -> Result<(Self, usize), ProtocolError> {
        decode_in_one_form(data)
    }
}

/// A definition reads from and writes to `serde` as the document schema it declares: its
/// keywords, without its generation, which only its bytes carry. Reading takes the shape of the
/// grammar alone, as [`DocumentTypeDefinition::try_from_schema`] does once a schema's
/// shorthands are expanded, and counts each level of nesting against
/// [`MAX_DEFINITION_DEPTH`](v0::nested::MAX_DEFINITION_DEPTH).
impl Serialize for DocumentTypeDefinition {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            DocumentTypeDefinition::V0(v0) => v0.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for DocumentTypeDefinition {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        DocumentTypeDefinitionV0::deserialize(deserializer).map(DocumentTypeDefinition::V0)
    }
}

/// The definitions read from and write to `serde` as the `$defs` they declare: a map of names,
/// each the property schema it names. Reading refuses a name written twice.
impl Serialize for SchemaDefinitions {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            SchemaDefinitions::V0(definitions) => serializer.collect_map(definitions.iter()),
        }
    }
}

impl<'de> Deserialize<'de> for SchemaDefinitions {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let definitions: BTreeMap<String, Property> =
            OrderedMap::<Property>::deserialize(deserializer)?
                .into_entries()
                .into_iter()
                .collect();
        Ok(SchemaDefinitions::V0(definitions.into()))
    }
}

/// Written as the schema it declares, as format version 1 of a contract writes a schema (a
/// `platform_value::Value`, which this trait admits): its integers are JSON numbers as a
/// schema's are.
#[cfg(feature = "json-conversion")]
impl JsonSafeFields for DocumentTypeDefinition {}

/// Written as the `$defs` it declares, as [`DocumentTypeDefinition`] is.
#[cfg(feature = "json-conversion")]
impl JsonSafeFields for SchemaDefinitions {}

/// The error of a schema that does not read as a definition.
#[cfg(feature = "json-conversion")]
fn shape_error(what: &str, error: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::DataContractError(DataContractError::InvalidContractStructure(format!(
        "{what} does not read as a typed definition: {error}"
    )))
}

/// Holds `schema` to what is checked before anything recurses into it: it nests no deeper than
/// a schema `platform_version` registers may (`max_depth`), and no object of it names a key
/// twice, which JSON would read as its last entry alone. Neither walk recurses.
#[cfg(feature = "json-conversion")]
fn preflight(
    what: &str,
    schema: &Value,
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    let max_depth = max_schema_depth(platform_version);
    if let Some(depth) = schema.first_depth_exceeding(max_depth) {
        return Err(shape_error(what, deeper_than_registered(depth, max_depth)));
    }
    match schema.first_repeated_text_key() {
        Some(repeated) => Err(shape_error(
            what,
            format!("it declares `{repeated}` more than once in one object"),
        )),
        None => Ok(()),
    }
}

/// `schema`, which passed [`preflight`], as the JSON a definition is read from. That JSON can
/// nest a level deeper than the value it comes from, which holds bytes as one value where JSON
/// writes a list of them: it is held to the depth a schema registers too, the depth a schema
/// is held to when it is written, so what reads also writes.
#[cfg(feature = "json-conversion")]
fn definition_json(
    what: &str,
    schema: &Value,
    platform_version: &PlatformVersion,
) -> Result<serde_json::Value, ProtocolError> {
    let json = schema
        .try_to_validating_json()
        .map_err(|error| shape_error(what, error))?;
    match deeper_than_a_schema_registers(&json, platform_version) {
        Some(deeper) => Err(shape_error(what, deeper)),
        None => Ok(json),
    }
}

/// The deepest a schema `platform_version` registers nests.
#[cfg(feature = "json-conversion")]
fn max_schema_depth(platform_version: &PlatformVersion) -> usize {
    usize::from(
        platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .schema
            .max_depth,
    )
}

/// What a schema nested `depth` values deep is refused with.
#[cfg(feature = "json-conversion")]
fn deeper_than_registered(depth: usize, max_depth: usize) -> String {
    format!("it nests {depth} values deep, past the maximum of {max_depth}")
}

/// How the JSON of a schema nests deeper than a schema `platform_version` registers may
/// (`max_depth`), if it does: a list and an object each add a level, one at the root included,
/// as `Value::first_depth_exceeding` counts them. Found without recursion.
#[cfg(feature = "json-conversion")]
fn deeper_than_a_schema_registers(
    schema: &serde_json::Value,
    platform_version: &PlatformVersion,
) -> Option<String> {
    let max_depth = max_schema_depth(platform_version);
    let mut pending = vec![(schema, 0usize)];
    while let Some((value, parent_depth)) = pending.pop() {
        let depth = match value {
            serde_json::Value::Array(_) | serde_json::Value::Object(_) => parent_depth + 1,
            _ => continue,
        };
        if depth > max_depth {
            return Some(deeper_than_registered(depth, max_depth));
        }
        match value {
            serde_json::Value::Array(values) => {
                pending.extend(values.iter().map(|value| (value, depth)))
            }
            serde_json::Value::Object(entries) => {
                pending.extend(entries.values().map(|value| (value, depth)))
            }
            _ => {}
        }
    }
    None
}

/// The error of a definition that does not write as a schema.
#[cfg(feature = "json-conversion")]
fn write_error(what: impl std::fmt::Display, error: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::DataContractError(DataContractError::InvalidContractStructure(format!(
        "{what} does not write as a schema: {error}"
    )))
}

/// `definition` as the schema it declares. Refused when the schema nests deeper than a schema
/// `platform_version` registers may, so that what is written can be read back: a definition
/// built in Rust can nest within its own bound and past that one.
#[cfg(feature = "json-conversion")]
fn definition_schema<T: Serialize>(
    what: &str,
    definition: &T,
    platform_version: &PlatformVersion,
) -> Result<Value, ProtocolError> {
    record_schema_written();
    let json = serde_json::to_value(definition).map_err(|error| write_error(what, error))?;
    match deeper_than_a_schema_registers(&json, platform_version) {
        Some(deeper) => Err(write_error(what, deeper)),
        None => Ok(Value::from(json)),
    }
}

/// Refuses `definition` where [`definition_schema`] refuses it, with the same error, and
/// writes no schema: for a build that is held to what writes back and reads nothing of what
/// is written. The definition is serialized as it is to be written, into nothing
/// ([`written_depth`]), so a value of it that refuses to be written refuses here, and the
/// depth its schema would nest to is counted as it goes. `what` names the definition in the
/// refusal, and is written only for one: a definition that writes costs no text.
#[cfg(feature = "json-conversion")]
fn ensure_definition_writes<T: Serialize>(
    what: impl std::fmt::Display,
    definition: &T,
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    let depth = match written_depth(definition) {
        Ok(depth) => depth,
        Err(error) => return Err(write_error(what, error)),
    };
    let max_depth = max_schema_depth(platform_version);
    if depth > max_depth {
        // The first value the walk of the written schema finds past the bound is one level
        // past it
        return Err(write_error(
            what,
            deeper_than_registered(max_depth + 1, max_depth),
        ));
    }
    Ok(())
}

#[cfg(all(test, feature = "json-conversion"))]
std::thread_local! {
    static SCHEMAS_WRITTEN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many times this thread has written a definition, a document type's or one of a
/// contract's, as the schema it declares, since it started: for a test that holds a build to
/// writing none.
#[cfg(all(test, feature = "json-conversion"))]
pub(crate) fn schemas_written() -> u64 {
    SCHEMAS_WRITTEN.with(std::cell::Cell::get)
}

/// Records one definition written as a schema. Nothing outside tests.
#[cfg(feature = "json-conversion")]
fn record_schema_written() {
    #[cfg(test)]
    SCHEMAS_WRITTEN.with(|count| count.set(count.get() + 1));
}

/// Where two schemas first differ, as a path of keys and positions: at their root when empty.
/// The keys of an object are compared whatever order they are written in, as the keywords of a
/// schema may be; the order of a map of names, which a definition keeps, is not checked here
/// but held by the type that keeps it ([`OrderedMap`](v0::support::OrderedMap)).
/// Both nest no deeper than a schema registers, which bounds the walk.
#[cfg(feature = "json-conversion")]
fn first_difference(read: &serde_json::Value, written: &serde_json::Value) -> Option<String> {
    use serde_json::Value as Json;
    let below = |key: String, difference: String| {
        if difference.is_empty() {
            key
        } else {
            format!("{key}.{difference}")
        }
    };
    match (read, written) {
        (Json::Object(read), Json::Object(written)) => {
            read.iter()
                .find_map(|(key, value)| match written.get(key) {
                    Some(other) => first_difference(value, other)
                        .map(|difference| below(key.clone(), difference)),
                    None => Some(key.clone()),
                })
                .or_else(|| written.keys().find(|key| !read.contains_key(*key)).cloned())
        }
        (Json::Array(read), Json::Array(written)) => read
            .iter()
            .zip(written)
            .enumerate()
            .find_map(|(index, (value, other))| {
                first_difference(value, other)
                    .map(|difference| below(index.to_string(), difference))
            })
            .or_else(|| {
                (read.len() != written.len()).then(|| read.len().min(written.len()).to_string())
            }),
        // Two numbers written the same: a JSON number equals another of the same value,
        // `0.0` and `-0.0` among them, which a definition tells apart
        (Json::Number(read), Json::Number(written)) => {
            let same = match (read.as_f64(), written.as_f64()) {
                (Some(read_float), Some(written_float)) if read.is_f64() || written.is_f64() => {
                    read.is_f64() == written.is_f64()
                        && read_float.to_bits() == written_float.to_bits()
                }
                _ => read == written,
            };
            (!same).then(String::new)
        }
        (read, written) => (read != written).then(String::new),
    }
}

/// Holds `definition`, read from the schema `json`, to writing that schema back. Each reader of
/// the grammar takes one shape, so this finds nothing; it is what makes "the definition says
/// what the schema says" a property of every definition read, whatever a reader is later made
/// to accept.
#[cfg(feature = "json-conversion")]
fn written_back<T: Serialize>(
    what: &str,
    definition: &T,
    json: &serde_json::Value,
) -> Result<(), ProtocolError> {
    let written = serde_json::to_value(definition).map_err(|error| shape_error(what, error))?;
    match first_difference(json, &written) {
        None => Ok(()),
        Some(place) => Err(shape_error(
            what,
            format!(
                "it would be written back as another schema, differing at `{}`",
                if place.is_empty() { "its root" } else { &place }
            ),
        )),
    }
}

/// Refuses `properties`, read from a schema, where a value that is stored says `"type":
/// "integer"`: a property, a member of an object or an element of a typed array, at any
/// depth. From protocol version 16 such a value names the integer type it is stored as, and
/// `integer`, which names none, is written only inside a `contains`, which stores nothing.
/// The refusal says where the first one is and what to name it: the type its bounds gave it
/// before.
#[cfg(feature = "json-conversion")]
fn ensure_integer_types_named<'p>(
    what: &str,
    properties: impl Iterator<Item = (&'p str, &'p Property)>,
) -> Result<(), ProtocolError> {
    for (name, property) in properties {
        let Some((mut path, unnamed)) = first_unnamed_integer(property) else {
            continue;
        };
        path.push(name);
        path.reverse();
        let before = match integer_type_bounds_gave(unnamed) {
            Some(ValueType::I64) => "`i64`".to_string(),
            Some(integer_type) => format!(
                "`{}` in a contract that sets `sizedIntegerTypes` and as `i64` in one that \
                 does not",
                integer_type.name()
            ),
            None => "`i64` in a contract that does not set `sizedIntegerTypes`".to_string(),
        };
        return Err(shape_error(
            what,
            format!(
                "`{}` declares `\"type\": \"integer\"`, which names no type a value is stored \
                 as. From protocol version 16 a property names its integer type, one of {}. \
                 Before, this one was stored as {before}; \
                 `DataContract::naming_integer_types` names the types of a contract written \
                 before",
                path.join("."),
                integer_type_names()
            ),
        ));
    }
    Ok(())
}

/// The first value `property` stores that says `"type": "integer"`, itself included, with
/// the keywords and names that lead to it from `property`, the last first. A `contains` is
/// not searched. Recursive, one level per object or array of a definition, which nests
/// within its bound.
#[cfg(feature = "json-conversion")]
fn first_unnamed_integer(property: &Property) -> Option<(Vec<&str>, &Property)> {
    if property.value_type == Some(ValueTypes::One(ValueType::Integer)) {
        return Some((Vec::new(), property));
    }
    for (name, member) in property
        .properties
        .iter()
        .flat_map(|members| members.iter())
    {
        if let Some((mut path, unnamed)) = first_unnamed_integer(&member.0) {
            path.extend([name, "properties"]);
            return Some((path, unnamed));
        }
    }
    let (mut path, unnamed) = first_unnamed_integer(&property.items.as_ref()?.0)?;
    path.push("items");
    Some((path, unnamed))
}

#[cfg(feature = "json-conversion")]
impl DocumentTypeDefinition {
    /// The definition of the document type `schema` declares, a document schema as a contract
    /// holds it: without `$schema` and without the contract's `$defs`.
    ///
    /// An integer property names the type it is stored as (`"type": "u16"`): a schema that
    /// says `"type": "integer"` for a value its document type stores, as a schema of protocol
    /// version 15 and below does, is refused, with the type to name. Inside a `contains`,
    /// which stores nothing, `integer` stays any whole number.
    ///
    /// The property type shorthands `platform_version` reads (`"type": "identifier"`,
    /// `"type": "bytes"` with a `size`) are written out in the definition as the byte arrays
    /// they stand for. What registration asks of a shorthand as such, a `size` within the most
    /// bytes a field may hold, is not asked here: this reads the contracts a network holds as
    /// well as those an author writes. Refuses a schema that names a key twice in one object, a keyword the
    /// grammar does not have, a keyword whose value is not of the kind it takes (a `null`
    /// where it takes none, a list where it takes an object), and a schema nested deeper than
    /// `platform_version` registers or than a definition holds
    /// ([`MAX_DEFINITION_DEPTH`](v0::nested::MAX_DEFINITION_DEPTH)): a `contains` inside a
    /// `contains`, or a list inside a list of literals, more than that many levels deep, which
    /// registration admits and no registered document type holds.
    pub fn try_from_schema(
        schema: &Value,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let what = "the document schema";
        // Before the shorthands are expanded, which keeps the last of a repeated key
        preflight(what, schema, platform_version)?;
        let expanded =
            DocumentType::expand_property_type_shorthands(schema, false, platform_version)?;
        if let Some(expanded) = &expanded {
            preflight(what, expanded, platform_version)?;
        }
        let json = definition_json(what, expanded.as_ref().unwrap_or(schema), platform_version)?;
        let definition = DocumentTypeDefinitionV0::deserialize(&json)
            .map_err(|error| shape_error(what, error))?;
        written_back(what, &definition, &json)?;
        ensure_integer_types_named(what, definition.properties.iter())?;
        Ok(DocumentTypeDefinition::V0(definition))
    }

    /// The document schema the definition declares: every keyword it holds, written as a
    /// document schema writes it. Refuses a definition nested deeper than one holds, and one
    /// whose schema would nest deeper than `platform_version` registers.
    pub fn to_schema(&self, platform_version: &PlatformVersion) -> Result<Value, ProtocolError> {
        match self {
            DocumentTypeDefinition::V0(v0) => {
                definition_schema("the definition", v0, platform_version)
            }
        }
    }

    /// Refuses the definition where [`Self::to_schema`] refuses it, with the same error, and
    /// writes no schema: what a build of a document type asks, which reads the definition and
    /// nothing of the schema it writes back to.
    pub fn ensure_writes_as_schema(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        match self {
            DocumentTypeDefinition::V0(v0) => {
                ensure_definition_writes("the definition", v0, platform_version)
            }
        }
    }
}

#[cfg(feature = "json-conversion")]
impl SchemaDefinitions {
    /// The definitions `schema_defs` declares, a contract's `$defs`, read as
    /// [`DocumentTypeDefinition::try_from_schema`] reads a document schema.
    pub fn try_from_schema_defs(
        schema_defs: &BTreeMap<DefinitionName, Value>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        for (name, schema) in schema_defs {
            preflight(
                &format!("the definition `{name}`"),
                schema,
                platform_version,
            )?;
        }
        let expanded = DocumentType::expand_schema_defs_property_type_shorthands(
            schema_defs,
            false,
            platform_version,
        )?;
        for (name, schema) in expanded.iter().flatten() {
            preflight(
                &format!("the definition `{name}`"),
                schema,
                platform_version,
            )?;
        }
        expanded
            .as_ref()
            .unwrap_or(schema_defs)
            .iter()
            .map(|(name, schema)| {
                let what = format!("the definition `{name}`");
                let json = definition_json(&what, schema, platform_version)?;
                let property =
                    Property::deserialize(&json).map_err(|error| shape_error(&what, error))?;
                written_back(&what, &property, &json)?;
                ensure_integer_types_named(
                    "the contract's `$defs`",
                    std::iter::once((name.as_str(), &property)),
                )?;
                Ok((name.clone(), property))
            })
            .collect::<Result<BTreeMap<_, _>, ProtocolError>>()
            .map(|definitions| SchemaDefinitions::V0(definitions.into()))
    }

    /// The schema the depth, `$ref` cycle and reference walk of registration reads for a
    /// contract with these definitions and no document type: a document type's base schema
    /// holding the `$defs` these write back to, the schema the first document type an update
    /// adds would be checked with. Registration under full validation walks it
    /// (`DocumentType::create_document_types_from_definitions`), and `check_tx` walks the same
    /// schema before its parse, which does not validate. Definitions that do not write back
    /// are refused with the error registration gives them: a consensus error where the rules of
    /// registration are compiled.
    pub fn schema_for_depth_check_without_document_types(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Value, ProtocolError> {
        let refusal = |error: ProtocolError| match error {
            ProtocolError::DataContractError(error) => {
                consensus_or_protocol_data_contract_error(error)
            }
            error => error,
        };
        let schema_defs = self.to_schema_defs(platform_version).map_err(refusal)?;
        DocumentType::enrich_with_base_schema(
            Value::Map(vec![]),
            Some(Value::from(schema_defs)),
            platform_version,
        )
        .map_err(refusal)
    }

    /// The `$defs` the definitions declare, written as
    /// [`DocumentTypeDefinition::to_schema`] writes a document schema.
    pub fn to_schema_defs(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<DefinitionName, Value>, ProtocolError> {
        record_definitions_written_back();
        match self {
            SchemaDefinitions::V0(definitions) => definitions
                .iter()
                .map(|(name, property)| {
                    definition_schema(
                        &format!("the definition `{name}`"),
                        property,
                        platform_version,
                    )
                    .map(|schema| (name.to_string(), schema))
                })
                .collect(),
        }
    }

    /// Refuses the definitions where [`Self::to_schema_defs`] refuses them, with the same
    /// error, that of the first of them in the order of their names that does not write, and
    /// writes no `$defs`.
    pub fn ensure_write_as_schema_defs(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        match self {
            SchemaDefinitions::V0(definitions) => {
                definitions.iter().try_for_each(|(name, property)| {
                    ensure_definition_writes(
                        format_args!("the definition `{name}`"),
                        property,
                        platform_version,
                    )
                })
            }
        }
    }
}

#[cfg(all(test, feature = "json-conversion"))]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn should_say_where_two_schemas_first_differ() {
        let read = json!({
            "type": "object",
            "properties": { "a": { "type": "string", "enum": ["x", "y"], "position": 0 } }
        });
        assert_eq!(first_difference(&read, &read), None);
        // Keywords in another order are the same schema
        assert_eq!(
            first_difference(&json!({ "a": 1, "b": 2 }), &json!({ "b": 2, "a": 1 })),
            None
        );
        for (written, place) in [
            // A keyword dropped, one added, a value changed, a list shortened
            (json!({ "type": "object" }), "properties"),
            (
                json!({
                    "type": "object",
                    "properties": { "a": { "type": "string", "enum": ["x", "y"], "position": 0 } },
                    "required": []
                }),
                "required",
            ),
            (
                json!({
                    "type": "object",
                    "properties": { "a": { "type": "string", "enum": ["x", "z"], "position": 0 } }
                }),
                "properties.a.enum.1",
            ),
            (
                json!({
                    "type": "object",
                    "properties": { "a": { "type": "string", "enum": ["x"], "position": 0 } }
                }),
                "properties.a.enum.1",
            ),
            // A whole number is not the integer it equals
            (
                json!({
                    "type": "object",
                    "properties": { "a": { "type": "string", "enum": ["x", "y"], "position": 0.0 } }
                }),
                "properties.a.position",
            ),
        ] {
            assert_eq!(
                first_difference(&read, &written).as_deref(),
                Some(place),
                "{written}"
            );
        }
        assert_eq!(first_difference(&json!(1), &json!(2)).as_deref(), Some(""));
        // Two numbers are the same when they are written the same
        assert_eq!(first_difference(&json!(0.0), &json!(0.0)), None);
        assert_eq!(first_difference(&json!(1.5), &json!(1.5)), None);
        for (read, written) in [
            (json!(0.0), json!(-0.0)),
            (json!(3), json!(3.0)),
            (json!(3.0), json!(3)),
            (json!(-3), json!(-3.0)),
            (json!(1.5), json!(2.5)),
        ] {
            assert_eq!(
                first_difference(&read, &written).as_deref(),
                Some(""),
                "{read} {written}"
            );
        }
    }

    /// The reading of a schema ends here: a definition that does not write the schema back is
    /// refused, whatever read it.
    #[test]
    fn should_refuse_a_definition_that_does_not_write_back_the_schema_it_was_read_from() {
        let schema = json!({ "type": "string", "maxLength": 5 });
        let property = Property::deserialize(&schema).expect("expected the property to read");
        written_back("the property", &property, &schema).expect("expected it to write back");

        let error = written_back(
            "the property",
            &property,
            &json!({ "type": "string", "maxLength": 5, "minLength": null }),
        )
        .expect_err("expected the dropped keyword to be refused")
        .to_string();
        assert!(
            error.contains("written back as another schema, differing at `minLength`"),
            "{error}"
        );
        let error = written_back("the property", &property, &json!(["string", 5]))
            .expect_err("expected the other shape to be refused")
            .to_string();
        assert!(error.contains("differing at `its root`"), "{error}");
    }
}
