#[cfg(feature = "validation")]
mod validate_update;
mod versioned_methods;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use crate::data_contract::document_type::index::{Index, IndexProperty};
use crate::data_contract::document_type::index_level::IndexLevel;
use crate::document::INITIAL_REVISION;
use crate::document::{Document, DocumentV0Getters};
use crate::prelude::{BlockHeight, CoreBlockHeight, Revision};
use crate::validation::SimpleConsensusValidationResult;
use crate::version::PlatformVersion;
use crate::ProtocolError;

use crate::consensus::basic::document::{
    DocumentGeneratedPropertiesTooLargeError, DocumentPropertyNotGeneratedError,
};
#[cfg(feature = "validation")]
use crate::consensus::basic::document::{
    DocumentPropertyMaxBytesExceededError, InvalidEncryptedPropertyShapeError,
};
use crate::consensus::state::document::referenced_entity_not_found_error::ReferencedEntityNotFoundError;
use crate::consensus::ConsensusError;
use crate::data_contract::document_type::accessors::{
    DocumentTypeV0Getters, DocumentTypeV2Getters,
};
use crate::data_contract::document_type::methods::versioned_methods::DocumentTypeV0MethodsVersioned;
use crate::data_contract::document_type::property_constraints::{
    DocumentSystemValues, SystemChange,
};
#[cfg(feature = "validation")]
use crate::data_contract::document_type::StringPropertySizes;
use crate::data_contract::document_type::{
    integer_value_for_type, DocumentPropertyReferenceTarget, DocumentPropertyType, GeneratedFrom,
    RandomDraw, RandomRange, SystemFunction, TokenFunction,
};
use crate::fee::Credits;
use crate::voting::vote_polls::contested_document_resource_vote_poll::ContestedDocumentResourceVotePoll;
use platform_value::btreemap_extensions::{
    BTreeValueMapInsertionPathHelper, BTreeValueMapPathHelper,
};
use platform_value::{Identifier, Value};

/// How much decoding one property of a document counts for, where an element of a list counts
/// for one ([`DocumentTypeBasicMethods::most_decoding_per_document`]).
const DECODING_PER_PROPERTY: u64 = 10;

/// How much decoding of the document it draws for one unit of draw work stands for
/// ([`DocumentTypeBasicMethods::random_draw_work`]).
const DECODING_PER_DRAW_WORK: u64 = 500;

/// The most decoding a document may take which a draw reads to key an index by one of its
/// values. The draw reads it once, where it decodes the drawn document twice and writes it again.
pub const MAX_DECODING_OF_A_REFERENCED_DOCUMENT: u64 = 2_000;

pub trait DocumentTypeBasicMethods: DocumentTypeV0Getters {
    fn unique_id_for_storage(&self) -> [u8; 32] {
        rand::random::<[u8; 32]>()
    }

    fn unique_id_for_document_field(
        &self,
        index_level: &IndexLevel,
        base_event: [u8; 32],
    ) -> Vec<u8> {
        let mut bytes = index_level.identifier().to_be_bytes().to_vec();
        bytes.extend_from_slice(&base_event);
        bytes
    }

    fn initial_revision(&self) -> Option<Revision> {
        if self.requires_revision() {
            Some(INITIAL_REVISION)
        } else {
            None
        }
    }

    /// Whether the type lists fields only its contract's moderators write
    /// (`moderatorAbilities.changeFields`, protocol version 14): a moderator's
    /// change is stored as an update, so such a type keeps a `$revision` on its
    /// documents even when their owners can not replace them. False on every
    /// generation before the keyword.
    fn has_moderator_changeable_fields(&self) -> bool {
        false
    }

    /// The type of the value a derived index property of the type holds (an
    /// index property `"<reference property>.<field>"` read from the referenced
    /// document, protocol version 14), `None` for any other name and on every
    /// generation before them. Encodes the values of such a property into keys,
    /// as [`DocumentTypeV0Getters::flattened_properties`] gives the types of the
    /// properties the documents hold.
    fn derived_index_property_type(&self, _name: &str) -> Option<&DocumentPropertyType> {
        None
    }

    fn requires_revision(&self) -> bool {
        self.documents_mutable()
            || self.documents_transferable().is_transferable()
            || self.trade_mode().seller_sets_price()
            || self.has_moderator_changeable_fields()
    }

    /// Checks the shape of every `encryptedFor` property `properties` supplies
    /// against the scheme its declaration names: at least the IV plus one
    /// block, and a multiple of the block length. Nothing else about a
    /// ciphertext is verifiable on chain. A declared property the document
    /// leaves out is not checked; whether it may be left out is the schema's
    /// `required` list's business.
    ///
    /// Meant to run after the JSON schema validation of `properties`, which
    /// already established that every supplied value is a byte array. A value
    /// that still is not one is reported as a zero-length ciphertext rather
    /// than skipped, so the two nodes can never disagree on it.
    ///
    /// Versioned on `validate_encrypted_property_shapes` in the document type
    /// method versions: `None` before protocol version 14 returns an empty
    /// result, which keeps the shipped structure validations that call it inert.
    #[cfg(feature = "validation")]
    fn validate_encrypted_property_shapes(
        &self,
        properties: &BTreeMap<String, Value>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .validate_encrypted_property_shapes
        {
            None => Ok(SimpleConsensusValidationResult::default()),
            Some(0) => Ok(self.validate_encrypted_property_shapes_v0(properties)),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "validate_encrypted_property_shapes".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    #[cfg(feature = "validation")]
    fn validate_encrypted_property_shapes_v0(
        &self,
        properties: &BTreeMap<String, Value>,
    ) -> SimpleConsensusValidationResult {
        let declared = self
            .flattened_properties()
            .iter()
            .filter_map(|(path, property)| Some((path, property.encrypted_for.as_ref()?)));
        for (path, encrypted_for) in declared {
            let Ok(Some(value)) = properties.get_optional_at_path(path) else {
                continue;
            };
            let length = match value {
                Value::Bytes(bytes) => bytes.len(),
                Value::Bytes20(_) => 20,
                Value::Bytes32(_) | Value::Identifier(_) => 32,
                Value::Bytes36(_) => 36,
                Value::Array(items) => items.len(),
                other => other
                    .to_binary_bytes()
                    .map(|bytes| bytes.len())
                    .unwrap_or(0),
            };
            let scheme = encrypted_for.scheme;
            if !scheme.is_valid_ciphertext_length(length) {
                return SimpleConsensusValidationResult::new_with_error(
                    InvalidEncryptedPropertyShapeError::new(
                        path.clone(),
                        scheme.as_str().to_string(),
                        u32::try_from(length).unwrap_or(u32::MAX),
                        scheme.minimum_ciphertext_length() as u32,
                        scheme.block_length() as u32,
                    )
                    .into(),
                );
            }
        }
        SimpleConsensusValidationResult::new()
    }

    /// Checks every string `properties` (the document's properties map) supplies for a
    /// string declaring `maxBytes` against it, counting UTF-8 bytes: the property's value,
    /// or every element of a typed array of strings, whose error names the element
    /// (`tags[2]`). A declared property the document leaves out is not checked, and a value
    /// that is not a string holds no bytes to count: the JSON schema validation that
    /// `DataContract::validate_document_properties` runs alongside refuses it.
    ///
    /// Versioned on `validate_max_bytes` in the document type method versions: `None`
    /// before protocol version 14 returns an empty result, which keeps the shipped document
    /// validation that calls it inert.
    #[cfg(feature = "validation")]
    fn validate_max_bytes_properties(
        &self,
        properties: &Value,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .validate_max_bytes
        {
            None => Ok(SimpleConsensusValidationResult::default()),
            Some(0) => Ok(self.validate_max_bytes_properties_v0(properties)),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "validate_max_bytes_properties".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    #[cfg(feature = "validation")]
    fn validate_max_bytes_properties_v0(
        &self,
        properties: &Value,
    ) -> SimpleConsensusValidationResult {
        let over = |path: String, value: &Value, max_bytes: u16| {
            let length = value.as_text()?.len();
            (length > max_bytes as usize).then(|| {
                DocumentPropertyMaxBytesExceededError::new(
                    path,
                    u32::try_from(length).unwrap_or(u32::MAX),
                    max_bytes,
                )
            })
        };
        for (path, property) in self.flattened_properties() {
            // A lookup error (an intermediate that is not a map) reads as absent: the schema
            // validation refuses that shape on its own
            let error = match &property.property_type {
                DocumentPropertyType::String(StringPropertySizes {
                    max_bytes: Some(max_bytes),
                    ..
                }) => {
                    let Ok(Some(value)) = properties.get_optional_value_at_path(path) else {
                        continue;
                    };
                    over(path.clone(), value, *max_bytes)
                }
                // A typed array declares on its items: every element is bounded on its own
                DocumentPropertyType::TypedArray(typed_array) => {
                    let DocumentPropertyType::String(StringPropertySizes {
                        max_bytes: Some(max_bytes),
                        ..
                    }) = typed_array.item_type.as_ref()
                    else {
                        continue;
                    };
                    let Ok(Some(Value::Array(elements))) =
                        properties.get_optional_value_at_path(path)
                    else {
                        continue;
                    };
                    elements.iter().enumerate().find_map(|(index, element)| {
                        over(format!("{path}[{index}]"), element, *max_bytes)
                    })
                }
                _ => continue,
            };
            if let Some(error) = error {
                return SimpleConsensusValidationResult::new_with_error(error.into());
            }
        }
        SimpleConsensusValidationResult::new()
    }

    /// Writes every `generatedFrom` property `data` (a created or replaced document's
    /// properties, as they arrive) leaves out, generated from its parameters: the platform
    /// generates a property a client does not send, and checks one it does send
    /// (`validate_generated_from_properties`). A property the document supplies is left as
    /// it is, whatever it holds, and nothing is written when a parameter is absent or is not
    /// a string (the schema validation refuses a parameter that is not a string on its own).
    ///
    /// Runs wherever a document arrives, before anything reads its data: the action
    /// transformers of document create, replace and indexOnly delete, and the proof
    /// verification that rebuilds the document a transition wrote.
    ///
    /// Returns the refusal of a document the platform writes nothing into: from generation 1
    /// (protocol version 16), one whose left-out values take more than
    /// `max_document_generated_bytes` bytes together, each counted as the longer of itself and
    /// the text it is generated from (`DocumentGeneratedPropertiesTooLargeError`). `data` is then as it arrived, and the
    /// caller refuses the document. `None` when every left-out value was written.
    ///
    /// Versioned on `fill_generated_properties` in the document type method versions:
    /// `None` before protocol version 14 leaves `data` untouched, which keeps the shipped
    /// transformers and proof verification that call it inert. Generation 0 (protocol
    /// versions 14 and 15) writes every left-out value and never refuses.
    fn fill_generated_properties(
        &self,
        data: &mut BTreeMap<String, Value>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ConsensusError>, ProtocolError>
    where
        Self: DocumentTypeV2Getters,
    {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .fill_generated_properties
        {
            None => Ok(None),
            Some(0) => {
                self.generate_properties_v0(data, false);
                Ok(None)
            }
            Some(1) => self.fill_generated_properties_v1(data, platform_version),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "fill_generated_properties".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    /// Sets every `generatedFrom` property of `data` (a document a client is about to
    /// send) to what the platform generates from its current parameters, replacing a value
    /// it holds and removing it when a parameter is absent. A document fetched, edited and
    /// sent back keeps the generated values of its old parameters, which the platform
    /// refuses; the transition builders call this instead of `fill_generated_properties`
    /// so the transition carries the values the platform would generate.
    ///
    /// Versioned on `fill_generated_properties` like it: `None` before protocol version 14
    /// leaves `data` untouched. Generation 1 limits what the platform writes on arrival and
    /// changes nothing here: the values a client sets travel in its transition, whose size
    /// holds them.
    fn regenerate_generated_properties(
        &self,
        data: &mut BTreeMap<String, Value>,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError>
    where
        Self: DocumentTypeV2Getters,
    {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .fill_generated_properties
        {
            None => Ok(()),
            Some(0) | Some(1) => {
                self.generate_properties_v0(data, true);
                Ok(())
            }
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "regenerate_generated_properties".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    /// `data` (a created or replaced document's properties, or an indexOnly delete's
    /// values, as a transition carries them) as the platform reads it on arrival: with
    /// every `generatedFrom` property it leaves out generated (`fill_generated_properties`).
    /// Borrowed as it is when the document type declares none, which covers every type
    /// parsed before protocol version 14; copied otherwise. For a reader of a transition
    /// outside its execution, such as a subscription filter, that must see what the
    /// platform stores. An error for data the platform refuses to fill, of which it stores
    /// nothing (`fill_generated_properties`).
    fn data_as_stored<'a>(
        &self,
        data: &'a BTreeMap<String, Value>,
        platform_version: &PlatformVersion,
    ) -> Result<Cow<'a, BTreeMap<String, Value>>, ProtocolError>
    where
        Self: DocumentTypeV2Getters,
    {
        if self.generated_from_fields().is_empty() {
            return Ok(Cow::Borrowed(data));
        }
        let mut stored = data.clone();
        // The platform stores no document it refuses to fill
        if let Some(refusal) = self.fill_generated_properties(&mut stored, platform_version)? {
            return Err(ProtocolError::ConsensusError(Box::new(refusal)));
        }
        Ok(Cow::Owned(stored))
    }

    /// Writes or checks every `generatedFrom` property of `data` whose function reads state
    /// (`sys.tokens`, protocol version 15), where `fill_generated_properties` writes the
    /// others. Such a value is generated when the document is created and kept after:
    ///
    /// * on a create (`stored` is `None`), and on a replace that changes the token the
    ///   parameter names, the value is `read` from state: a left-out property is written,
    ///   and a sent one must equal it;
    /// * on a replace that keeps the token (`stored`, the replaced document's properties,
    ///   names the same one), the stored value is kept: a left-out property is written with
    ///   it, and a sent one must equal it.
    ///
    /// Returns the refusal of the first property that does not pass: a sent value other than
    /// the one generated or kept (`DocumentPropertyNotGeneratedError`), or a token that does
    /// not exist (`ReferencedEntityNotFoundError`, naming the parameter). Leaves alone a
    /// property whose parameter is absent, repeated or not an identifier, and one whose path
    /// repeats a key: the schema validation and `validate_generated_from_properties` refuse
    /// those on their own.
    ///
    /// `read` returns the value of a function for a token, `None` when the token does not
    /// exist; the platform reads it from state, billing the reads to the write. Only the
    /// platform calls this: a client holds no state and leaves such a property out
    /// (`regenerate_generated_properties` removes it).
    ///
    /// Inert on a type without such a declaration, which covers every type parsed before
    /// protocol version 15 (generation 1 of `apply_generated_from` is the first to admit a
    /// `sys.tokens` function).
    fn generate_state_read_properties<E>(
        &self,
        data: &mut BTreeMap<String, Value>,
        stored: Option<&BTreeMap<String, Value>>,
        mut read: impl FnMut(TokenFunction, Identifier) -> Result<Option<Value>, E>,
    ) -> Result<Option<ConsensusError>, E>
    where
        Self: DocumentTypeV2Getters,
    {
        for (path, generated_from) in self.generated_from_fields() {
            let SystemFunction::Token(function) = generated_from.function else {
                continue;
            };
            let Some(param) = generated_from.property_params().next() else {
                continue;
            };
            let (Ok(sent), Ok(Some(token))) = (
                read_data_at_path(data, path),
                read_data_at_path(data, param),
            ) else {
                continue;
            };
            // Read before the document's schema is validated: a text too long to be an
            // identifier is left to that validation without being decoded.
            let Ok(token_id) = token.to_bounded_identifier() else {
                continue;
            };
            let sent = sent.cloned();
            let kept = stored.and_then(|stored| {
                let stored_token = read_data_at_path(stored, param).ok()??;
                (stored_token.to_bounded_identifier().ok()? == token_id)
                    .then(|| read_data_at_path(stored, path).ok().flatten().cloned())
                    .flatten()
            });
            let value = match kept {
                Some(kept) => kept,
                None => match read(function, token_id)? {
                    Some(value) => value,
                    None => {
                        return Ok(Some(
                            ReferencedEntityNotFoundError::new(
                                token_id,
                                DocumentPropertyReferenceTarget::Token,
                                param.to_string(),
                            )
                            .into(),
                        ))
                    }
                },
            };
            match sent {
                None => {
                    // Registration puts the parameter inside every object that holds the
                    // property, so the objects on the way are maps: the parameter was read
                    // through them. If the insert ever failed, the property would stay
                    // absent and the schema validation would judge the document without it.
                    let _ = data.insert_at_path(path, value);
                }
                Some(sent) => {
                    if !same_integer(&sent, &value) {
                        return Ok(Some(not_generated(self.name(), path, generated_from)));
                    }
                }
            }
        }
        Ok(None)
    }

    /// Keeps every `generatedFrom` property of `data` that a random function generates
    /// (`sys.random`, protocol version 17) as the stored document has it. The platform draws
    /// such a value from the block's random seed after the block that creates the document,
    /// so no client knows it when it sends the document:
    ///
    /// * on a create (`stored` is `None`), the property stays absent, which marks it as pending
    ///   ([`Self::pending_random_properties`]), and a sent one is refused, since a client cannot
    ///   pick the value;
    /// * on a replace (`stored`, the replaced document's properties), a left-out property is
    ///   written with the stored value, and a sent one must equal it. While the stored document
    ///   waits for its draw, it stays absent and a sent one is refused.
    ///
    /// Returns the refusal of the first property that does not pass
    /// (`DocumentPropertyNotGeneratedError`). Leaves alone a property whose path repeats a key,
    /// which the schema validation and `validate_generated_from_properties` refuse on their
    /// own. Only the platform calls this: a client leaves such a property out
    /// (`regenerate_generated_properties` removes it).
    ///
    /// Inert on a type without such a declaration, which covers every type parsed before
    /// protocol version 17.
    fn keep_random_properties(
        &self,
        data: &mut BTreeMap<String, Value>,
        stored: Option<&BTreeMap<String, Value>>,
    ) -> Option<ConsensusError>
    where
        Self: DocumentTypeV2Getters,
    {
        for (path, generated_from) in self.generated_from_fields() {
            if !generated_from.function.draws_at_random() {
                continue;
            }
            let Ok(sent) = read_data_at_path(data, path) else {
                continue;
            };
            let kept = match stored.map(|stored| read_data_at_path(stored, path)) {
                None => None,
                Some(Ok(kept)) => kept,
                Some(Err(RepeatedKey)) => continue,
            };
            match (sent, kept) {
                (Some(sent), Some(kept)) if same_integer(sent, kept) => {}
                (Some(_), _) => return Some(not_generated(self.name(), path, generated_from)),
                (None, Some(kept)) => {
                    let kept = kept.clone();
                    // Registration requires every object around the property, so the objects on
                    // the way are there; the schema validation refuses a document without them
                    let _ = data.insert_at_path(path, kept);
                }
                (None, None) => {}
            }
        }
        None
    }

    /// The paths of the `sys.random` properties (protocol version 17) that a document holding
    /// `properties` still waits for: the type draws them and the document lacks them. The draw
    /// that follows the block creating the document writes them, and nothing removes them
    /// after. Empty on a type without such a declaration, which covers every type parsed before
    /// protocol version 17.
    fn pending_random_properties(&self, properties: &BTreeMap<String, Value>) -> Vec<&str>
    where
        Self: DocumentTypeV2Getters,
    {
        self.generated_from_fields()
            .iter()
            .filter(|(path, generated_from)| {
                generated_from.function.draws_at_random()
                    && matches!(read_data_at_path(properties, path), Ok(None))
            })
            .map(|(path, _)| path.as_str())
            .collect()
    }

    /// Writes into `document` each `sys.random` property it still waits for
    /// ([`Self::pending_random_properties`]), with what `value_of` gives for its path and
    /// range, at the property's width. Returns whether there was one.
    ///
    /// Fails only on a type registration does not admit.
    fn write_pending_random_properties(
        &self,
        document: &mut Document,
        value_of: impl Fn(&str, RandomRange) -> Option<i128>,
    ) -> Result<bool, ProtocolError>
    where
        Self: DocumentTypeV2Getters + Sized,
    {
        let pending = self.pending_random_properties(document.properties());
        for path in &pending {
            let corrupted = |reason: &str| {
                ProtocolError::CorruptedCodeExecution(format!(
                    "cannot write the random value at {path} of a {}: {reason}",
                    self.name()
                ))
            };
            let property = self
                .flattened_properties()
                .get(*path)
                .ok_or_else(|| corrupted("the type has no such property"))?;
            let range = property
                .generated_from
                .as_ref()
                .and_then(|generated_from| generated_from.range)
                .ok_or_else(|| corrupted("the property has no range"))?;
            let value = value_of(path, range)
                .and_then(|value| integer_value_for_type(&property.property_type, value))
                .ok_or_else(|| corrupted("the value does not fit the property"))?;
            document
                .properties_mut()
                .insert_at_path(path, value)
                .map_err(|error| corrupted(&error.to_string()))?;
        }
        Ok(!pending.is_empty())
    }

    /// Draws the `sys.random` properties `document` still waits for from `seed`, the seed of
    /// the block that created it (protocol version 17), as the platform does at the start of
    /// the next block. Returns whether there was one.
    ///
    /// A client that holds the document as that block left it, and a seed it has verified,
    /// knows the values before the next block.
    fn draw_pending_random_properties(
        &self,
        document: &mut Document,
        seed: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<bool, ProtocolError>
    where
        Self: DocumentTypeV2Getters + Sized,
    {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .schema
            .random_generated_from
        {
            Some(0) => {
                let document_id = document.id();
                self.write_pending_random_properties(document, |path, range| {
                    RandomDraw {
                        contract_id: self.data_contract_id(),
                        document_type_name: self.name(),
                        document_id,
                        path,
                    }
                    .uniform_v0(seed, range)
                })
            }
            None => Err(ProtocolError::UnknownVersionMismatch {
                method: "draw_pending_random_properties (not active)".to_string(),
                known_versions: vec![0],
                received: 0,
            }),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "draw_pending_random_properties".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// How much decoding one document of this type may take: one for each element its lists may
    /// have, and [`DECODING_PER_PROPERTY`] for each property, which has a name and a place of its
    /// own in the document. The bytes are left out: reading even 64 KB of text once is within a
    /// unit of draw work, and the bytes of the document drawn for were in the block before.
    fn most_decoding_per_document(&self) -> u64 {
        self.flattened_properties()
            .values()
            .fold(0u64, |decoding, property| {
                let elements = match &property.property_type {
                    DocumentPropertyType::TypedArray(list) => u64::from(list.max_items),
                    // The schema parser makes neither, and nothing bounds their elements
                    DocumentPropertyType::Array(_) | DocumentPropertyType::VariableTypeArray(_) => {
                        u64::from(u32::MAX)
                    }
                    _ => 0,
                };
                decoding
                    .saturating_add(DECODING_PER_PROPERTY)
                    .saturating_add(elements)
            })
    }

    /// The work the draw of one document of this type takes (protocol version 17). The draw
    /// writes the document again, one unit for each [`DECODING_PER_DRAW_WORK`] of its decoding or
    /// part of it, and one for each value drawn. It reads the documents its indexes take values
    /// from (`derived_index_properties`), one unit each: registration holds their types to
    /// [`MAX_DECODING_OF_A_REFERENCED_DOCUMENT`]. And it touches every entry the document has in an index:
    ///
    /// - it adds the entries of an index holding a drawn property, each a unit and one for each
    ///   property of the index;
    /// - it refreshes those of every other index, since an entry commits to the document it
    ///   points at, each a unit and one for each four properties of the index or part of them;
    /// - either way an entry takes one more for each two rankings of the index
    ///   ([`Index::rankings`]) or part of them.
    ///
    /// Zero for a type without a `sys.random` property. A block adds it up over the documents it
    /// creates (`SystemLimits::max_random_draw_work_per_block`), and registration bounds it for
    /// one document (`SystemLimits::max_random_draw_work_per_document`).
    fn random_draw_work(&self) -> u32
    where
        Self: DocumentTypeV2Getters,
    {
        let drawn: Vec<&str> = self
            .generated_from_fields()
            .iter()
            .filter(|(_, generated_from)| generated_from.function.draws_at_random())
            .map(|(path, _)| path.as_str())
            .collect();
        if drawn.is_empty() {
            return 0;
        }
        let index_work = self.indexes().values().fold(0u64, |work, index| {
            let (properties, rankings) = (index.properties.len() as u64, index.rankings() as u64);
            let holds_a_drawn_one = index
                .properties
                .iter()
                .any(|property| drawn.contains(&property.name.as_str()));
            let work_per_entry = if holds_a_drawn_one {
                1 + properties + rankings.div_ceil(2)
            } else {
                1 + properties.div_ceil(4) + rankings.div_ceil(2)
            };
            work.saturating_add(
                index
                    .entries_per_document(self.flattened_properties())
                    .saturating_mul(work_per_entry),
            )
        });
        let read_through: BTreeSet<&str> = self
            .derived_index_properties()
            .values()
            .map(|derived| derived.reference_property.as_str())
            .collect();
        let document_work = self
            .most_decoding_per_document()
            .div_ceil(DECODING_PER_DRAW_WORK)
            .saturating_add((read_through.len() + drawn.len()) as u64);
        u32::try_from(index_work.saturating_add(document_work)).unwrap_or(u32::MAX)
    }

    /// Writes into `data` (a document rebuilt from a create or replace transition) every
    /// property only the platform generates (`sys.tokens`, read from state, and `sys.random`,
    /// drawn from the block's random seed) that it leaves out while supplying the
    /// parameters, as `stored` (the document as the platform stored it) holds it. A proof
    /// verifier rebuilds the document a transition wrote to compare it with the proved one,
    /// and holds no state: it takes such a value from the proved document, which the
    /// platform judged when it wrote it (`generate_state_read_properties`), or drew after the
    /// block. A value the proved document still waits for stays absent. A value the transition
    /// sent stays, so a proved document holding another fails the comparison.
    ///
    /// Inert on a type without such a declaration, which covers every type parsed before
    /// protocol version 15.
    fn adopt_state_generated_properties(
        &self,
        data: &mut BTreeMap<String, Value>,
        stored: &BTreeMap<String, Value>,
    ) where
        Self: DocumentTypeV2Getters,
    {
        for (path, generated_from) in self.generated_from_fields() {
            if !generated_from.function.platform_generated() {
                continue;
            }
            let params_supplied = generated_from
                .property_params()
                .all(|param| matches!(read_data_at_path(data, param), Ok(Some(_))));
            if !params_supplied || !matches!(read_data_at_path(data, path), Ok(None)) {
                continue;
            }
            if let Ok(Some(value)) = read_data_at_path(stored, path) {
                let value = value.clone();
                let _ = data.insert_at_path(path, value);
            }
        }
    }

    /// Whether two documents of this type holding the properties `a` and `b` store the same
    /// ones, the type's transient properties left out: each holds every property the other
    /// does, and each declared property is stored the same, its two values encoded as the
    /// document serializer encodes them, so an integer a `number` property stores as the same
    /// float matches it and a negative zero does not match zero. A value holding an object
    /// member the type does not declare, at any depth, matches nothing: the serializer would
    /// leave the member out, so this type, such as a copy of the contract from before an
    /// update added the member, cannot tell what was stored for it. Nor does a value naming a
    /// member twice, at any depth: the serializer would keep one of the two, and document
    /// validation refuses such a write. A property the type does
    /// not declare, a `$` key such as `$price` included, is compared by value. A proof
    /// verifier rebuilds the document a create or a replace wrote and compares it with the
    /// proved one this way, as the document stores it.
    fn stores_the_same_properties(
        &self,
        a: &BTreeMap<String, Value>,
        b: &BTreeMap<String, Value>,
    ) -> bool {
        let transient = self.transient_fields();
        let kept = |properties: &'_ BTreeMap<String, Value>| {
            properties
                .iter()
                .filter(|(field, _)| !transient.contains(*field))
                .count()
        };
        kept(a) == kept(b)
            && a.iter()
                .filter(|(field, _)| !transient.contains(*field))
                .all(|(field, value)| {
                    b.get(field)
                        .is_some_and(|other| match self.properties().get(field) {
                            Some(property) => {
                                let stores_all_of = |value: &Value| {
                                    property.property_type.declares_every_member(value)
                                        && value.first_repeated_text_key().is_none()
                                };
                                stores_all_of(value)
                                    && stores_all_of(other)
                                    && property.stores_the_same(value, other)
                            }
                            None => value.equal_underlying_data(other),
                        })
                })
    }

    /// Generation 0 of `fill_generated_properties` (`replace_present` false), and
    /// `regenerate_generated_properties` (`replace_present` true) in every generation.
    fn generate_properties_v0(&self, data: &mut BTreeMap<String, Value>, replace_present: bool)
    where
        Self: DocumentTypeV2Getters,
    {
        for (path, generated_from) in self.generated_from_fields() {
            if replace_present {
                remove_at_path(data, path);
            } else if !matches!(data.get_optional_at_path(path), Ok(None)) {
                // Supplied, or unreadable (an intermediate that is not a map, which the
                // schema validation refuses on its own): either way not the platform's to
                // write
                continue;
            }
            let arguments: Option<Vec<&str>> = generated_from
                .property_params()
                .map(|param| match data.get_optional_at_path(param) {
                    Ok(Some(Value::Text(value))) => Some(value.as_str()),
                    _ => None,
                })
                .collect();
            let Some(generated) =
                arguments.and_then(|arguments| generated_from.function.apply(&arguments))
            else {
                continue;
            };
            // Registration puts every parameter inside every object that holds the
            // property, so the objects on the way are present and are maps: the parameters
            // were read through them. The insert cannot fail; if it ever did, the property
            // would stay absent and the generatedFrom check would refuse the document.
            let _ = data.insert_at_path(path, Value::Text(generated));
        }
    }

    /// Generation 1 of `fill_generated_properties` (protocol version 16): generation 0's
    /// values, written only when together they count at most
    /// `max_document_generated_bytes` UTF-8 bytes. A value counts as the longer of itself and the text it is generated from: a
    /// function reads all of that text whatever it returns, so the count holds the work as
    /// well as what is written. The walk follows the document type's order and stops at the
    /// first property that takes the total past the limit, before generating it when the text
    /// it reads already does. Nothing is written then, and the refusal names the property. So
    /// the platform reads and holds at most the limit and one value more before it refuses,
    /// however many properties the type generates from one parameter.
    ///
    /// Writing after the walk gives what generation 0 gives by writing during it: no
    /// parameter is generated itself, so no value read is one written here.
    fn fill_generated_properties_v1(
        &self,
        data: &mut BTreeMap<String, Value>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ConsensusError>, ProtocolError>
    where
        Self: DocumentTypeV2Getters,
    {
        // A type that generates nothing has nothing to limit: the limit is read only where
        // it applies
        if self.generated_from_fields().is_empty() {
            return Ok(None);
        }
        let max_generated_bytes = platform_version
            .system_limits
            .max_document_generated_bytes
            .ok_or_else(|| {
                ProtocolError::CorruptedCodeExecution(
                    "fill_generated_properties 1 is selected without \
                     max_document_generated_bytes"
                        .to_string(),
                )
            })?;
        let max_generated_bytes_total = u64::from(max_generated_bytes);
        let too_large = |path: &String| -> ConsensusError {
            DocumentGeneratedPropertiesTooLargeError::new(
                self.name().clone(),
                path.clone(),
                max_generated_bytes,
            )
            .into()
        };
        let mut generated_values: Vec<(&str, String)> = Vec::new();
        let mut counted_bytes: u64 = 0;
        for (path, generated_from) in self.generated_from_fields() {
            if !matches!(data.get_optional_at_path(path), Ok(None)) {
                // Supplied, or unreadable (an intermediate that is not a map, which the
                // schema validation refuses on its own): either way not the platform's to
                // write
                continue;
            }
            let arguments: Option<Vec<&str>> = generated_from
                .property_params()
                .map(|param| match data.get_optional_at_path(param) {
                    Ok(Some(Value::Text(value))) => Some(value.as_str()),
                    _ => None,
                })
                .collect();
            // What `SystemFunction::apply` generates from: a string transformation of its one
            // parameter. Any other function, or number of parameters, writes nothing here
            let (SystemFunction::StringTransformation(transformation), Some([source])) =
                (generated_from.function, arguments.as_deref())
            else {
                continue;
            };
            let read_bytes = source.len() as u64;
            if counted_bytes.saturating_add(read_bytes) > max_generated_bytes_total {
                return Ok(Some(too_large(path)));
            }
            let generated = transformation.apply(source);
            counted_bytes = counted_bytes.saturating_add(read_bytes.max(generated.len() as u64));
            if counted_bytes > max_generated_bytes_total {
                return Ok(Some(too_large(path)));
            }
            generated_values.push((path.as_str(), generated));
        }
        for (path, generated) in generated_values {
            // Registration puts every parameter inside every object that holds the
            // property, so the objects on the way are present and are maps: the parameters
            // were read through them. The insert cannot fail; if it ever did, the property
            // would stay absent and the generatedFrom check would refuse the document.
            let _ = data.insert_at_path(path, Value::Text(generated));
        }
        Ok(None)
    }

    /// Checks every `generatedFrom` property of `properties` (the document's properties
    /// map) against its parameters: when every parameter is present the property must hold
    /// what the function generates from them, and when a parameter is absent the property
    /// must be absent too. A document that repeats a key on the way to the property or to
    /// a parameter is refused as well: the schema validation and the stored document keep
    /// the last of repeated keys, where the platform generated from the first. The first
    /// property that does not pass is refused with `DocumentPropertyNotGeneratedError`. For
    /// a string transformation, a value that is not a string is not compared: the JSON
    /// schema validation that `DataContract::validate_document_properties` runs alongside
    /// refuses it, and its result is reported first.
    ///
    /// A document that arrived at the platform has been through
    /// `fill_generated_properties`, so a left-out property whose parameters are present is
    /// already written; one that has not (a client validating a document before sending
    /// it) is refused for the missing property. A property whose function reads state
    /// (`sys.tokens`) is judged here only for its absence when a parameter is absent: the
    /// platform judged its value when it built the write
    /// (`generate_state_read_properties`), and a client cannot. That judgment comes earlier
    /// in a write than this check and the schema validation, so on a create or replace its
    /// refusal (`DocumentPropertyNotGeneratedError` for a value other than the token's, or
    /// `ReferencedEntityNotFoundError` for a token that does not exist) is reported before
    /// any schema error.
    ///
    /// Versioned on `validate_generated_from` in the document type method versions: `None`
    /// before protocol version 14 returns an empty result, which keeps the shipped document
    /// validation that calls it inert.
    #[cfg(feature = "validation")]
    fn validate_generated_from_properties(
        &self,
        properties: &Value,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>
    where
        Self: DocumentTypeV2Getters,
    {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .validate_generated_from
        {
            None => Ok(SimpleConsensusValidationResult::default()),
            Some(0) => Ok(self.validate_generated_from_properties_v0(properties)),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "validate_generated_from_properties".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    #[cfg(feature = "validation")]
    fn validate_generated_from_properties_v0(
        &self,
        properties: &Value,
    ) -> SimpleConsensusValidationResult
    where
        Self: DocumentTypeV2Getters,
    {
        for (path, generated_from) in self.generated_from_fields() {
            let generated = match (
                read_at_path(properties, path),
                generated_from
                    .property_params()
                    .map(|param| read_at_path(properties, param))
                    .collect::<Result<Vec<_>, RepeatedKey>>(),
            ) {
                (Err(RepeatedKey), _) | (_, Err(RepeatedKey)) => false,
                (Ok(value), Ok(arguments)) => {
                    if arguments.iter().any(Option::is_none) {
                        // Nothing to generate from: the property must be left out too
                        value.is_none()
                    } else if generated_from.function.platform_generated() {
                        // Generated from state (protocol version 15) or drawn at random (17; inert
                        // before: no type parsed earlier declares such a function): the
                        // platform checked it when it built the write
                        // (`generate_state_read_properties`, `keep_random_properties`), and a
                        // client, which cannot know it, leaves it out
                        true
                    } else {
                        let texts: Option<Vec<&str>> = arguments
                            .iter()
                            .map(|argument| argument.and_then(|argument| argument.as_text()))
                            .collect();
                        match (value.map(|value| value.as_text()), texts) {
                            (None, _) => false,
                            (Some(Some(value)), Some(arguments)) => {
                                generated_from.function.apply(&arguments).as_deref() == Some(value)
                            }
                            // A value that is not a string: the schema validation refuses it
                            _ => true,
                        }
                    }
                }
            };
            if !generated {
                return SimpleConsensusValidationResult::new_with_error(
                    DocumentPropertyNotGeneratedError::new(
                        self.name().clone(),
                        path.clone(),
                        generated_from.function.as_str().to_string(),
                        generated_from
                            .property_params()
                            .map(str::to_string)
                            .collect(),
                    )
                    .into(),
                );
            }
        }
        SimpleConsensusValidationResult::new()
    }

    fn top_level_indices(&self) -> Vec<&IndexProperty> {
        self.indexes()
            .values()
            .filter_map(|index| index.properties.first())
            .collect()
    }

    // This should normally just be 1 item, however we keep a vec in case we want to change things
    //  in the future.
    fn top_level_indices_of_contested_unique_indexes(&self) -> Vec<&IndexProperty> {
        self.indexes()
            .values()
            .filter_map(|index| {
                if index.contested_index.is_some() {
                    index.properties.first()
                } else {
                    None
                }
            })
            .collect()
    }
}

/// Whether two values hold the same integer, whatever width each is stored at.
fn same_integer(a: &Value, b: &Value) -> bool {
    match (a.to_integer::<i128>(), b.to_integer::<i128>()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// The refusal of `path`, a property `generated_from` generates, holding another value.
fn not_generated(
    document_type: &str,
    path: &str,
    generated_from: &GeneratedFrom,
) -> ConsensusError {
    DocumentPropertyNotGeneratedError::new(
        document_type.to_string(),
        path.to_string(),
        generated_from.function.as_str().to_string(),
        generated_from
            .property_params()
            .map(str::to_string)
            .collect(),
    )
    .into()
}

/// A map on the way to a path holds the path's key more than once.
pub struct RepeatedKey;

/// The value at a dotted `path` of a document's properties: `Ok(None)` when it is absent or
/// the path runs through a value that is not a map (the schema validation refuses that
/// shape on its own), `Err` when a map on the way holds the path's key more than once. The
/// schema validation and the stored document keep the last of repeated keys, where a plain
/// path read finds the first, so a value checked through the first could differ from the
/// one stored: every check that must read what is stored reads through here.
#[cfg(feature = "validation")]
fn read_at_path<'a>(properties: &'a Value, path: &str) -> Result<Option<&'a Value>, RepeatedKey> {
    read_path_segments(properties, path.split('.'))
}

/// The value at a dotted `path` of a document's data, read as [`read_at_path`] reads it.
pub fn read_data_at_path<'a>(
    data: &'a BTreeMap<String, Value>,
    path: &str,
) -> Result<Option<&'a Value>, RepeatedKey> {
    let mut segments = path.split('.');
    let Some(value) = segments.next().and_then(|first| data.get(first)) else {
        return Ok(None);
    };
    read_path_segments(value, segments)
}

/// The paths of the properties only the platform generates (`sys.tokens`, read from state, and
/// `sys.random`, drawn from the block's random seed) that `properties`, a document's data,
/// leaves out while supplying their parameters. The platform writes a value read from state
/// when it builds the write (`generate_state_read_properties`), before it judges the rules, and
/// no rule reads a value drawn at random; a client leaves both out
/// (`regenerate_generated_properties`) and does not know it. Empty on a type without such a
/// declaration, which covers every type parsed before protocol version 15.
pub(crate) fn state_generated_paths_left_out<'a>(
    generated_from_fields: &'a [(String, GeneratedFrom)],
    properties: &Value,
) -> Vec<(&'a str, &'a GeneratedFrom)> {
    generated_from_fields
        .iter()
        .filter(|(path, generated_from)| {
            generated_from.function.platform_generated()
                && matches!(read_path_segments(properties, path.split('.')), Ok(None))
                && generated_from.property_params().all(|param| {
                    matches!(
                        read_path_segments(properties, param.split('.')),
                        Ok(Some(_))
                    )
                })
        })
        .map(|(path, generated_from)| (path.as_str(), generated_from))
        .collect()
}

/// `properties`, a document's data, as a client's schema check reads it: each property
/// generated from state that it leaves out while supplying its parameter
/// ([`state_generated_paths_left_out`]) holds a value the property admits whatever the
/// state, in place of the one the platform writes before checking it, which the client does
/// not know. Registration admits `sys.tokens.decimals` only on an integer property holding
/// every value from 0 to 255, declared in place with every object holding it (no `$ref`,
/// which would bring in schemas it does not judge), inside no object declaring `const` or
/// `enum` (which would compare the value), so 0 stands in. `sys.random.uniform` is admitted on
/// the same terms, on an integer property whose `minimum` and `maximum` bound the values drawn,
/// so its `minimum` stands in. A `required` list naming such a property, and its
/// bounds, then pass, the keys of every object are those the platform's document has, and
/// every other check reads the data as it is. `properties` as it
/// is on a type without such a declaration, which covers every type parsed before protocol
/// version 15.
pub(crate) fn with_state_generated_stand_ins(
    generated_from_fields: &[(String, GeneratedFrom)],
    properties: Value,
) -> Value {
    with_stand_ins_for(generated_from_fields, properties, |_| true)
}

/// `properties`, a document's data, as consensus's schema check reads it: a `sys.random`
/// property the document still waits for holds the stand-in a client's check reads
/// ([`with_state_generated_stand_ins`]), so the document is judged as it stands once drawn, and
/// what counts the properties of an object counts the drawn ones. `properties` as it is on a type
/// without such a declaration, which covers every type parsed before protocol version 17.
pub(crate) fn with_pending_random_stand_ins(
    generated_from_fields: &[(String, GeneratedFrom)],
    properties: Value,
) -> Value {
    with_stand_ins_for(generated_from_fields, properties, |function| {
        function.draws_at_random()
    })
}

/// `properties` with a stand-in for each property only the platform generates that it leaves
/// out, among those generated by a function `covered` admits.
fn with_stand_ins_for(
    generated_from_fields: &[(String, GeneratedFrom)],
    mut properties: Value,
    covered: impl Fn(&SystemFunction) -> bool,
) -> Value {
    for (path, generated_from) in state_generated_paths_left_out(generated_from_fields, &properties)
        .into_iter()
        .filter(|(_, generated_from)| covered(&generated_from.function))
    {
        let stand_in = match generated_from.function {
            SystemFunction::Token(TokenFunction::Decimals) => Value::U8(0),
            SystemFunction::Random(_) => {
                let Some(minimum) = generated_from.range.map(|range| range.minimum()) else {
                    continue;
                };
                // At most 64 bits wide, so one of the two holds it
                match (i64::try_from(minimum), u64::try_from(minimum)) {
                    (Ok(minimum), _) => Value::I64(minimum),
                    (_, Ok(minimum)) => Value::U64(minimum),
                    _ => continue,
                }
            }
            // A client generates these itself
            SystemFunction::StringTransformation(_) | SystemFunction::Hash(_) => continue,
        };
        // The parameter was read through the objects on the way, which registration puts
        // around the property too, so they are maps; were the insert to fail, the schema
        // check would judge the data without the value, as it did before.
        let _ = properties.set_value_at_full_path(path, stand_in);
    }
    properties
}

/// The value `segments` lead to from `current`, refusing a map that holds a segment's key
/// more than once.
fn read_path_segments<'a, 'p>(
    mut current: &'a Value,
    segments: impl Iterator<Item = &'p str>,
) -> Result<Option<&'a Value>, RepeatedKey> {
    for segment in segments {
        let Value::Map(map) = current else {
            return Ok(None);
        };
        let mut matches = map
            .iter()
            .filter(|(key, _)| key.as_text() == Some(segment))
            .map(|(_, value)| value);
        let Some(value) = matches.next() else {
            return Ok(None);
        };
        if matches.next().is_some() {
            return Err(RepeatedKey);
        }
        current = value;
    }
    Ok(Some(current))
}

/// Removes the value at a dotted `path` of a document's properties, if there is one.
fn remove_at_path(data: &mut BTreeMap<String, Value>, path: &str) {
    match path.split_once('.') {
        None => {
            data.remove(path);
        }
        Some((head, rest)) => {
            if let Some(value) = data.get_mut(head) {
                // A value on the way that is not a map holds nothing to remove
                let _ = value.remove_optional_value_at_path(rest);
            }
        }
    }
}

/// The flat field list the v0 (protocol versions <= 13, frozen on chain)
/// matchers run over, assembled the way `select_best_index` always has:
/// equality fields first, then the range and `in` fields, then any
/// order-by fields not already present. The v0 selection loops must keep
/// receiving exactly this list for on-chain replay.
fn flatten_query_fields<'a>(
    equality_fields: &[&'a str],
    range_field: Option<&'a str>,
    in_field_name: Option<&'a str>,
    order_by: &[&'a str],
) -> Vec<&'a str> {
    let mut fields = equality_fields.to_vec();
    if let Some(range_field) = range_field {
        fields.push(range_field);
    }
    if let Some(in_field_name) = in_field_name {
        fields.push(in_field_name);
    }
    for field in order_by {
        if !fields.contains(field) {
            fields.push(field);
        }
    }
    fields
}

// TODO: Some of those methods are only for tests. Hide under feature
pub trait DocumentTypeV0Methods: DocumentTypeV0Getters + DocumentTypeV0MethodsVersioned {
    /// Best index for a query's bound fields, given by role. Version 0
    /// (protocol versions <= 13, frozen on chain) flattens the roles into
    /// one positionless field set; version 1 (protocol version 14+)
    /// additionally requires the fields to cover a contiguous prefix of
    /// the index — the shape the positional path lowering depends on.
    fn index_for_types(
        &self,
        equality_fields: &[&str],
        range_field: Option<&str>,
        in_field_name: Option<&str>,
        order_by: &[&str],
        platform_version: &PlatformVersion,
    ) -> Result<Option<(&Index, u16)>, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .index_for_types
        {
            0 => Ok(self.index_for_types_v0(
                &flatten_query_fields(equality_fields, range_field, in_field_name, order_by),
                in_field_name,
                order_by,
            )),
            1 => Ok(self.index_for_types_v1(equality_fields, range_field, in_field_name, order_by)),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "index_for_types".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    /// [`Self::index_for_types`] restricted to the indexes `filter` admits.
    ///
    /// Candidates rejected by `filter` are skipped before they are scored, so
    /// they can never be returned. This is the only correct way to require a
    /// property of the selected index: because several indexes can cover the
    /// same fields and ties are broken by the index map's name ordering,
    /// checking the property after an unrestricted search can reject the
    /// winner but cannot surface the index the caller actually needed.
    ///
    /// Shares the `index_for_types` feature-version gate — the filter narrows
    /// the candidate set, it does not change how a candidate is scored.
    fn index_for_types_matching(
        &self,
        equality_fields: &[&str],
        range_field: Option<&str>,
        in_field_name: Option<&str>,
        order_by: &[&str],
        filter: impl Fn(&Index) -> bool,
        platform_version: &PlatformVersion,
    ) -> Result<Option<(&Index, u16)>, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .index_for_types
        {
            0 => Ok(self.index_for_types_matching_v0(
                &flatten_query_fields(equality_fields, range_field, in_field_name, order_by),
                in_field_name,
                order_by,
                filter,
            )),
            1 => Ok(self.index_for_types_matching_v1(
                equality_fields,
                range_field,
                in_field_name,
                order_by,
                filter,
            )),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "index_for_types_matching".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    /// [`Self::index_for_types_matching`] with terminals (an indexOnly
    /// index's member-key property) as matchable deepest components. The
    /// returned bool says whether the winning index consumed its terminal;
    /// generic (non-terminal) matches always take precedence, so on any
    /// document type without terminals this is exactly
    /// [`Self::index_for_types_matching`]. Shares the `index_for_types`
    /// feature-version gate: terminal participation only changes outcomes
    /// on indexOnly document types, which cannot exist below protocol
    /// version 14.
    fn index_for_types_matching_including_terminal(
        &self,
        equality_fields: &[&str],
        range_field: Option<&str>,
        in_field_name: Option<&str>,
        order_by: &[&str],
        filter: impl Fn(&Index) -> bool,
        platform_version: &PlatformVersion,
    ) -> Result<Option<(&Index, u16, bool)>, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .index_for_types
        {
            0 => Ok(self.index_for_types_matching_including_terminal_v0(
                &flatten_query_fields(equality_fields, range_field, in_field_name, order_by),
                in_field_name,
                order_by,
                filter,
            )),
            1 => Ok(self.index_for_types_matching_including_terminal_v1(
                equality_fields,
                range_field,
                in_field_name,
                order_by,
                filter,
            )),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "index_for_types_matching_including_terminal".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    fn serialize_value_for_key(
        &self,
        key: &str,
        value: &Value,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .serialize_value_for_key
        {
            0 => self.serialize_value_for_key_v0(key, value),
            1 => self.serialize_value_for_key_v1(key, value),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "serialize_value_for_key".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }
    fn deserialize_value_for_key(
        &self,
        key: &str,
        serialized_value: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<Value, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .deserialize_value_for_key
        {
            0 => self.deserialize_value_for_key_v0(key, serialized_value),
            1 => self.deserialize_value_for_key_v1(key, serialized_value),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "deserialize_value_for_key".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    /// Whether the generations of [`Self::serialize_value_for_key`] key
    /// `key_name`, a property or derived index property, differently: an
    /// unsigned integer that does not keep generation 0's keys
    /// ([`Self::unsigned_integer_tree_key_property_type`]).
    fn tree_keys_differ_between_generations(&self, key_name: &str) -> bool {
        self.unsigned_integer_tree_key_property_type(key_name)
            .is_some()
    }

    /// A contested index's value as the paths of its vote poll key it:
    /// generation 0's key ([`Self::serialize_value_for_key`] before protocol
    /// version 14), whatever generation keys the document type's own indexes.
    /// A poll, the contenders and votes under it and the vote records of the
    /// masternodes that voted address one another by these paths, so a poll
    /// keeps one path for its whole life, across a protocol version that
    /// changes the key generation.
    fn serialize_value_for_vote_poll_key(
        &self,
        key_name: &str,
        value: &Value,
    ) -> Result<Vec<u8>, ProtocolError> {
        self.serialize_value_for_key_v0(key_name, value)
    }

    /// Reads a key [`Self::serialize_value_for_vote_poll_key`] wrote.
    fn deserialize_value_for_vote_poll_key(
        &self,
        key_name: &str,
        key: &[u8],
    ) -> Result<Value, ProtocolError> {
        self.deserialize_value_for_key_v0(key_name, key)
    }

    /// The key [`Self::serialize_value_for_key`] of `platform_version` writes
    /// for `key_name` for the value a generation-0 `key` holds: the inverse of
    /// [`Self::tree_key_in_generation_0`], for the first block of protocol
    /// version 14, which rewrites the keys generation 0 wrote.
    ///
    /// Versioned on `serialize_value_for_key` like its inverse, so a new
    /// generation needs its own arm in both.
    fn tree_key_from_generation_0(
        &self,
        key_name: &str,
        key: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .serialize_value_for_key
        {
            0 => Ok(key.to_vec()),
            // Generation 1 differs only by the top bit of an unsigned integer
            // key, and flipping it again undoes it
            1 => self.tree_key_in_generation_0(key_name, key, platform_version),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "tree_key_from_generation_0".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    /// `key`, which [`Self::serialize_value_for_key`] of `platform_version`
    /// wrote for `key_name`, as generation 0 of it writes the same value: for
    /// a key that keeps generation 0 whatever generation keys the indexes, a
    /// contested index's value in the path of its vote poll
    /// ([`Self::serialize_value_for_vote_poll_key`]), when only the key of the
    /// current generation is at hand.
    ///
    /// Versioned on `serialize_value_for_key`, since it undoes exactly what
    /// that generation changed: unchanged under generation 0, and under
    /// generation 1 an unsigned integer key has its top bit flipped back.
    fn tree_key_in_generation_0(
        &self,
        key_name: &str,
        key: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, ProtocolError> {
        self.tree_key_into_generation_0(key_name, key.to_vec(), platform_version)
    }

    /// [`Self::tree_key_in_generation_0`] on an owned key, converted in place:
    /// a key both generations write the same is returned as it is.
    fn tree_key_into_generation_0(
        &self,
        key_name: &str,
        key: Vec<u8>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .serialize_value_for_key
        {
            0 => Ok(key),
            1 => Ok(
                match self.unsigned_integer_tree_key_property_type(key_name) {
                    Some(property_type) => {
                        property_type.unsigned_tree_key_into_other_generation(key)
                    }
                    None => key,
                },
            ),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "tree_key_into_generation_0".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    fn max_size(&self, platform_version: &PlatformVersion) -> Result<u16, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .max_size
        {
            0 => self.max_size_v0(platform_version),
            1 => self.max_size_v1(platform_version),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "max_size".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    fn estimated_size(&self, platform_version: &PlatformVersion) -> Result<u16, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .estimated_size
        {
            0 => self.estimated_size_v0(platform_version),
            1 => self.estimated_size_v1(platform_version),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "estimated_size".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    fn create_document_from_data(
        &self,
        data: Value,
        owner_id: Identifier,
        block_height: BlockHeight,
        core_block_height: CoreBlockHeight,
        document_entropy: [u8; 32],
        platform_version: &PlatformVersion,
    ) -> Result<Document, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .create_document_from_data
        {
            0 => self.create_document_from_data_v0(
                data,
                owner_id,
                block_height,
                core_block_height,
                document_entropy,
                platform_version,
            ),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "create_document_from_data".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// Creates a document at the current time based on specified document type information.
    /// This function requires that all properties provided are pre-validated according to
    /// the document's schema requirements.
    ///
    /// # Parameters:
    /// - `id`: An identifier for the document. Unique within the context of the document's type.
    /// - `owner_id`: The identifier of the entity that will own this document.
    /// - `block_height`: The block height at which this document is considered to have been created.
    ///   While this value is recorded in the document, it is ignored when the document is broadcasted
    ///   to the network. This is because the actual block height at the time of broadcast may differ.
    ///   This parameter is included to fulfill schema requirements that specify a block height; you may
    ///   use the current block height, a placeholder value of 0, or any other value as necessary.
    /// - `core_block_height`: Similar to `block_height`, this represents the core network's block height
    ///   at the document's creation time. It is handled the same way as `block_height` regarding broadcast
    ///   and schema requirements.
    /// - `properties`: A collection of properties for the document, structured as a `BTreeMap<String, Value>`.
    ///   These must be pre-validated to match the document's schema definitions.
    /// - `platform_version`: A reference to the current version of the platform for which the document is created.
    ///
    /// # Returns:
    /// A `Result<Document, ProtocolError>`, which is `Ok` if the document was successfully created, or an error
    /// indicating what went wrong during the creation process.
    ///
    /// # Note:
    /// The `block_height` and `core_block_height` are primarily included for schema compliance and local record-keeping.
    /// These values are not used when the document is broadcasted to the network, as the network assigns its own block
    /// heights upon receipt and processing of the document. After broadcasting, it is recommended to update these fields
    /// in their created_at/updated_at variants as well as the base created_at/updated_at in the client-side
    /// representation of the document to reflect the values returned by the network. The base created_at/updated_at
    /// uses current time when creating the local document and is also ignored as it is also set network side.
    fn create_document_with_prevalidated_properties(
        &self,
        id: Identifier,
        owner_id: Identifier,
        block_height: BlockHeight,
        core_block_height: CoreBlockHeight,
        properties: BTreeMap<String, Value>,
        platform_version: &PlatformVersion,
    ) -> Result<Document, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .create_document_with_prevalidated_properties
        {
            0 => self.create_document_with_prevalidated_properties_v0(
                id,
                owner_id,
                block_height,
                core_block_height,
                properties,
                platform_version,
            ),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "create_document_with_prevalidated_properties".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// Figures out the minimum prefunded voting balance needed for a document
    fn prefunded_voting_balance_for_document(
        &self,
        document: &Document,
        platform_version: &PlatformVersion,
    ) -> Result<Option<(String, Credits)>, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .prefunded_voting_balance_for_document
        {
            0 => Ok(self.prefunded_voting_balance_for_document_v0(document, platform_version)),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "prefunded_voting_balances_for_document".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// Gets the vote poll associated with a document
    fn contested_vote_poll_for_document(
        &self,
        document: &Document,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ContestedDocumentResourceVotePoll>, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .contested_vote_poll_for_document
        {
            0 => self.contested_vote_poll_for_document_v0(document, platform_version),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "contested_vote_poll_for_document".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }
    /// Gets the vote poll associated with a document
    fn contested_vote_poll_for_document_properties(
        &self,
        document_properties: &BTreeMap<String, Value>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ContestedDocumentResourceVotePoll>, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .contested_vote_poll_for_document
        {
            0 => self.contested_vote_poll_for_document_properties_v0(
                document_properties,
                platform_version,
            ),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "contested_vote_poll_for_document_properties".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// Judges the `distinctFrom` declarations of the document type against a document's
    /// `data` and the id of the identity writing it: an identifier property whose value
    /// equals the named property of the same document, or the writer's `$ownerId`, fails
    /// with `DocumentPropertyNotDistinctError` (10419). A declaration whose named property
    /// is absent from `data` passes. Reads the transition alone, so it runs in the structure
    /// stage of document create and replace, and of transfer and purchase against the
    /// stored document and its new owner.
    ///
    /// `None` in the version table (protocol versions before 14) selects the behavior of
    /// the versions that predate the keyword: nothing is checked, as no parsed property
    /// carries a declaration there.
    fn validate_distinct_from_properties(
        &self,
        data: &BTreeMap<String, Value>,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>
    where
        Self: DocumentTypeV2Getters,
    {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .validate_distinct_from
        {
            None => Ok(SimpleConsensusValidationResult::default()),
            Some(0) => Ok(self.validate_distinct_from_properties_v0(data, owner_id)),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "validate_distinct_from_properties".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// Judges a document's properties, `data` (a map), against every rule of the document
    /// type's `propertyConstraints`, in name order: the first rule it breaks fails with
    /// `DocumentPropertyConstraintViolatedError` (10422), naming the rule and why (the rule
    /// does not hold, or evaluating it overflowed, divided by zero, raised to a negative
    /// power or read a value that is not an integer). A property the document
    /// leaves out counts as 0, or as its `ifAbsent` value; `$ownerId`, the system
    /// times and heights and `$revision` read `system`, the values of the document version
    /// being written (an owner the caller does not know equals no identifier, and a rule
    /// reading a time, a height or a revision it does not know is not judged), and a read
    /// through `$old.` the stored version `system` gives (a rule reading one it does not give
    /// is not judged). Unless consensus judges the write (`system.consensus`), a rule reading
    /// a property generated from state (`sys.tokens`) that `data` leaves out while supplying
    /// its parameter is not judged either: the platform writes the value before judging, and
    /// a client does not know it. A write changing only some fields of a stored document
    /// (`system.changed_fields`, a moderator's change) is judged only against the rules
    /// reading what it changes. Reads the properties and `system` alone:
    /// `DataContract::validate_document_properties` runs it after the schema validation,
    /// so document create and replace, and every client validating a document, apply it.
    ///
    /// `None` in the version table (protocol versions before 14) selects the behavior of
    /// the versions that predate the keyword: nothing is checked, as no parsed document
    /// type carries a rule there.
    fn validate_property_constraints(
        &self,
        data: &Value,
        system: &DocumentSystemValues,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>
    where
        Self: DocumentTypeV2Getters,
    {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .validate_property_constraints
        {
            None => Ok(SimpleConsensusValidationResult::default()),
            Some(0) => self.validate_property_constraints_v0(data, system),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "validate_property_constraints".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// Judges a document being created or replaced against the rules of the document
    /// type's `propertyConstraints` that read a document one of its references points at
    /// (`{ "referenced": [reference, field] }`), in name order: the first rule it breaks
    /// fails with `DocumentPropertyConstraintViolatedError` (10422), as
    /// [`Self::validate_property_constraints`] would. `data` holds the document's
    /// properties and `referenced`, by reference property, the values those rules read of
    /// the documents the references point at, which consensus reads with the references it
    /// checks; `system` holds the rest, the totals and the stored version included, taken
    /// by value so that marking the referenced values given copies none of it. Every other
    /// rule of the type was judged before the references were checked, and is not judged
    /// again. A type with no such rule costs nothing, the data not even copied.
    ///
    /// Versioned with [`Self::validate_property_constraints`]: `None` before protocol
    /// version 14, where no parsed document type carries a rule.
    fn validate_referencing_property_constraints(
        &self,
        data: &BTreeMap<String, Value>,
        referenced: BTreeMap<String, Value>,
        system: DocumentSystemValues,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>
    where
        Self: DocumentTypeV2Getters,
    {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .validate_property_constraints
        {
            None => Ok(SimpleConsensusValidationResult::default()),
            Some(0) => self.validate_referencing_property_constraints_v0(data, referenced, system),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "validate_referencing_property_constraints".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// Judges a stored document's properties, `data`, against the rules of the document
    /// type's `propertyConstraints` that `change` can break, with `system` the document's
    /// system values after it, in name order. A transfer or a purchase gives the document a
    /// new owner, a new transfer time and heights and the next revision, a price update a
    /// new update time and heights and the next revision, and a moderator's restore brings
    /// it back as it was while the totals around it may have moved; none changes a property,
    /// so the rules reading what it changes, of the document or, through `$old.`, of the
    /// stored version `system` gives, are the only ones it can break
    /// ([`PropertyConstraint::reads_change`]), and the first broken fails with
    /// `DocumentPropertyConstraintViolatedError` (10422) as it would on a write. The document
    /// type's other rules held when the document was last written and still do. A type with
    /// no such rule costs nothing, and its data is not copied.
    ///
    /// Versioned with [`Self::validate_property_constraints`]: `None` before protocol
    /// version 14, where no parsed document type carries a rule.
    ///
    /// [`PropertyConstraint::reads_change`]: crate::data_contract::document_type::property_constraints::PropertyConstraint::reads_change
    fn validate_property_constraints_for_system_change(
        &self,
        data: &BTreeMap<String, Value>,
        system: &DocumentSystemValues,
        change: SystemChange,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>
    where
        Self: DocumentTypeV2Getters,
    {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .validate_property_constraints
        {
            None => Ok(SimpleConsensusValidationResult::default()),
            Some(0) => {
                self.validate_property_constraints_for_system_change_v0(data, system, change)
            }
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "validate_property_constraints_for_system_change".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// Judges the owner's delete of a stored document, with id `document_id` and properties
    /// `data` (a map), against every rule of the document type's `deleteConstraints`, in name
    /// order:
    /// the first rule the stored document breaks fails with
    /// `DocumentDeleteConstraintViolatedError` (40147), naming the document, the rule and
    /// why, as `propertyConstraints` would. `system` holds the stored document's owner and
    /// its times and heights, and the `countOf` and `sumOf` totals consensus read as they
    /// will be once the document is gone. A type with no rule costs nothing.
    ///
    /// Versioned with [`Self::validate_property_constraints`]: `None` before protocol
    /// version 14, where no parsed document type carries a rule.
    fn validate_delete_constraints(
        &self,
        document_id: Identifier,
        data: &Value,
        system: &DocumentSystemValues,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>
    where
        Self: DocumentTypeV2Getters,
    {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .methods
            .validate_property_constraints
        {
            None => Ok(SimpleConsensusValidationResult::default()),
            Some(0) => self.validate_delete_constraints_v0(document_id, data, system),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "validate_delete_constraints".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    fn sanitize_document_properties(&self, properties: &mut BTreeMap<String, Value>) {
        // Iterate through each property in the document
        for (field_name, field_value) in properties.iter_mut() {
            // Get the property definition from the document type schema
            if let Some(property_def) = self.properties().get(field_name) {
                // Sanitize the value based on its property type
                property_def.property_type.sanitize_value_mut(field_value);
            }
            // If the property is not in the schema, leave it as is
            // (validation will catch unknown properties later)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_contract::config::DataContractConfig;
    use crate::data_contract::document_type::permissions::DocumentTypePermissionsGetters;
    use crate::data_contract::document_type::{
        DocumentType, CONTRACT_VERSION_STAMP_MAX_SIZE, EDITOR_ID_SIZE, MAX_BASE58_INDEX_KEY_LENGTH,
        MAX_INDEX_SIZE,
    };
    use crate::data_contract::errors::DataContractError;
    use platform_value::{platform_value, Identifier};

    /// Build a document type from a schema using latest platform version.
    fn build_doc_type(name: &str, schema: Value) -> DocumentType {
        build_doc_type_at(name, schema, PlatformVersion::latest())
    }

    fn build_doc_type_at(
        name: &str,
        schema: Value,
        platform_version: &PlatformVersion,
    ) -> DocumentType {
        let config = DataContractConfig::default_for_version(platform_version)
            .expect("should create default config");
        DocumentType::try_from_schema(
            Identifier::new([1; 32]),
            1,
            config.version(),
            name,
            schema,
            None,
            &BTreeMap::new(),
            &config,
            false,
            &mut Vec::new(),
            platform_version,
        )
        .expect("should build doc type")
    }

    // --------------------------------------------------------------
    // DocumentTypeBasicMethods::stores_the_same_properties
    // --------------------------------------------------------------

    /// Properties are compared as their type stores them: an integer for a `number`, a byte
    /// array in either form and a nested `number` sent as an integer store the same, a
    /// negative zero does not store as zero, transient properties are left out, and a property
    /// the type does not declare is compared by value.
    #[test]
    fn should_compare_properties_by_what_their_type_stores() {
        let reading = build_doc_type(
            "reading",
            platform_value!({
                "type": "object",
                "properties": {
                    "amount": {"type": "number", "position": 0},
                    "digest": {"type": "array", "byteArray": true, "maxItems": 32, "position": 1},
                    "meta": {
                        "type": "object",
                        "position": 2,
                        "properties": {"level": {"type": "number", "position": 0}},
                        "required": ["level"],
                        "additionalProperties": false,
                    },
                    "draft": {"type": "string", "maxLength": 20, "position": 3},
                },
                "transient": ["draft"],
                "additionalProperties": false,
            }),
        );
        let level = |value: Value| Value::Map(vec![(Value::Text("level".to_string()), value)]);
        let properties = |entries: Vec<(&str, Value)>| -> BTreeMap<String, Value> {
            entries
                .into_iter()
                .map(|(field, value)| (field.to_string(), value))
                .collect()
        };
        let stored = properties(vec![
            ("amount", Value::Float(5.0)),
            ("digest", Value::Bytes(vec![1, 2, 3])),
            ("meta", level(Value::Float(2.0))),
            ("$price", Value::U64(10)),
        ]);
        let written = properties(vec![
            ("amount", Value::U64(5)),
            (
                "digest",
                Value::Array(vec![Value::U8(1), Value::U8(2), Value::U8(3)]),
            ),
            ("meta", level(Value::U64(2))),
            ("$price", Value::U32(10)),
            ("draft", Value::Text("never stored".to_string())),
        ]);
        assert!(reading.stores_the_same_properties(&stored, &written));
        assert!(reading.stores_the_same_properties(&written, &stored));

        let zero = |amount: f64| {
            let mut zero = stored.clone();
            zero.insert("amount".to_string(), Value::Float(amount));
            zero
        };
        assert!(reading.stores_the_same_properties(&zero(-0.0), &zero(-0.0)));
        assert!(
            !reading.stores_the_same_properties(&zero(0.0), &zero(-0.0)),
            "a negative zero is stored apart from zero"
        );

        // A member the type does not declare, which the serializer would leave out, as a copy
        // of the contract from before an update that added it reads
        let with_undeclared_member = Value::Map(vec![
            (Value::Text("level".to_string()), Value::Float(2.0)),
            (
                Value::Text("unit".to_string()),
                Value::Text("kg".to_string()),
            ),
        ]);
        // A member named twice, of which the serializer would keep one
        let with_repeated_member = Value::Map(vec![
            (Value::Text("level".to_string()), Value::Float(1.0)),
            (Value::Text("level".to_string()), Value::Float(2.0)),
        ]);
        for (field, value) in [
            ("amount", Some(Value::U64(6))),
            ("digest", None),
            ("meta", Some(level(Value::Float(2.5)))),
            ("meta", Some(with_undeclared_member)),
            ("meta", Some(with_repeated_member)),
            ("$price", Some(Value::U64(11))),
            ("note", Some(Value::Text("undeclared".to_string()))),
        ] {
            let mut changed = written.clone();
            match value {
                Some(value) => changed.insert(field.to_string(), value),
                None => changed.remove(field),
            };
            assert!(
                !reading.stores_the_same_properties(&stored, &changed),
                "{field} changed"
            );
            assert!(
                !reading.stores_the_same_properties(&changed, &stored),
                "{field} changed, the other way round"
            );
        }
    }

    // --------------------------------------------------------------
    // DocumentTypeV0Methods::estimated_size
    // --------------------------------------------------------------

    /// A note type with one `text` property.
    fn note_schema(text: Value) -> Value {
        platform_value!({
            "type": "object",
            "properties": {"text": text},
            "additionalProperties": false,
        })
    }

    /// A string of up to 20000 characters without `maxBytes`: up to 80000
    /// bytes, past `u16::MAX`.
    fn long_text() -> Value {
        platform_value!({"type": "string", "maxLength": 20000, "position": 0})
    }

    #[test]
    fn should_estimate_a_string_past_16383_characters_as_a_string_without_max_length() {
        let platform_version = PlatformVersion::latest();
        let long = build_doc_type("note", note_schema(long_text()));
        let unbounded = build_doc_type(
            "note",
            note_schema(platform_value!({"type": "string", "position": 0})),
        );

        let estimated_size = long
            .as_ref()
            .estimated_size(platform_version)
            .expect("the long string is estimated");
        assert_eq!(
            estimated_size,
            unbounded
                .as_ref()
                .estimated_size(platform_version)
                .expect("the unbounded string is estimated")
        );
        // Half of u16::MAX, rounded up, and the contract-version stamp
        assert_eq!(estimated_size, 32768 + CONTRACT_VERSION_STAMP_MAX_SIZE);
    }

    #[test]
    fn should_estimate_a_typed_array_of_strings_past_16383_characters() {
        let platform_version = PlatformVersion::latest();
        let list = build_doc_type(
            "list",
            platform_value!({
                "type": "object",
                "properties": {
                    "items": {
                        "type": "array",
                        "items": {"type": "string", "maxLength": 20000},
                        "maxItems": 2,
                        "position": 0
                    }
                },
                "additionalProperties": false,
            }),
        );

        // Between the one-byte count of an empty list and u16::MAX
        assert_eq!(
            list.as_ref()
                .estimated_size(platform_version)
                .expect("the typed array is estimated"),
            32768 + CONTRACT_VERSION_STAMP_MAX_SIZE
        );
    }

    /// Generation 0, which protocol version 13 selects, still fails on the
    /// overflow.
    #[test]
    fn should_fail_the_estimate_of_a_string_past_16383_characters_at_protocol_version_13() {
        let platform_version = PlatformVersion::get(13).expect("expected version 13");
        let long = build_doc_type_at("note", note_schema(long_text()), platform_version);

        assert!(matches!(
            long.as_ref().estimated_size(platform_version),
            Err(ProtocolError::Overflow(_))
        ));
    }

    /// Below 16384 characters both generations size every property alike;
    /// generation 1 adds only the contract-version stamp.
    #[test]
    fn should_estimate_bounded_properties_as_protocol_version_13_does_plus_the_stamp() {
        let platform_version = PlatformVersion::latest();
        let platform_version_13 = PlatformVersion::get(13).expect("expected version 13");
        let schema = platform_value!({
            "type": "object",
            "properties": {
                "title": {"type": "string", "minLength": 3, "maxLength": 16383, "position": 0},
                "count": {"type": "integer", "minimum": 0, "maximum": 1000, "position": 1},
                "data": {"type": "array", "byteArray": true, "maxItems": 64, "position": 2},
                "owner": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 32,
                    "maxItems": 32,
                    "contentMediaType": "application/x.dash.dpp.identifier",
                    "position": 3
                }
            },
            "additionalProperties": false,
        });
        let at_latest = build_doc_type("doc", schema.clone());
        let at_13 = build_doc_type_at("doc", schema, platform_version_13);

        assert_eq!(
            at_latest
                .as_ref()
                .estimated_size(platform_version)
                .expect("estimated"),
            at_13
                .as_ref()
                .estimated_size(platform_version_13)
                .expect("estimated")
                + CONTRACT_VERSION_STAMP_MAX_SIZE
        );
    }

    // --------------------------------------------------------------
    // DocumentTypeV0Methods::max_size
    // --------------------------------------------------------------

    /// A string of 20000 characters without `maxBytes` counts as `u16::MAX`
    /// bytes toward the largest size, as a string without `maxLength` does,
    /// from protocol version 15. Generation 0, which protocol version 14
    /// selects, fails on the overflow.
    #[test]
    fn should_hold_a_string_past_16383_characters_at_u16_max_in_the_largest_size() {
        let platform_version = PlatformVersion::latest();
        let long = build_doc_type("note", note_schema(long_text()));
        let unbounded = build_doc_type(
            "note",
            note_schema(platform_value!({"type": "string", "position": 0})),
        );
        assert_eq!(
            long.as_ref()
                .max_size(platform_version)
                .expect("the long string is sized"),
            u16::MAX
        );
        assert_eq!(
            unbounded
                .as_ref()
                .max_size(platform_version)
                .expect("the unbounded string is sized"),
            u16::MAX
        );

        let platform_version_14 = PlatformVersion::get(14).expect("expected version 14");
        let long_14 = build_doc_type_at("note", note_schema(long_text()), platform_version_14);
        assert!(matches!(
            long_14.as_ref().max_size(platform_version_14),
            Err(ProtocolError::Overflow(_))
        ));
    }

    /// Below the cap both generations size every property alike, an object's
    /// members and a typed array's elements included.
    #[test]
    fn should_size_bounded_properties_as_protocol_version_14_does() {
        let platform_version_14 = PlatformVersion::get(14).expect("expected version 14");
        let schema = platform_value!({
            "type": "object",
            "properties": {
                "title": {"type": "string", "minLength": 3, "maxLength": 100, "position": 0},
                "count": {"type": "integer", "minimum": 0, "maximum": 1000, "position": 1},
                "data": {"type": "array", "byteArray": true, "maxItems": 64, "position": 2},
                "meta": {
                    "type": "object",
                    "properties": {
                        "name": {"type": "string", "maxLength": 10, "position": 0},
                        "rank": {"type": "integer", "minimum": 0, "maximum": 9, "position": 1},
                    },
                    "additionalProperties": false,
                    "position": 3,
                },
                "tags": {
                    "type": "array",
                    "items": {"type": "string", "maxLength": 10},
                    "maxItems": 4,
                    "position": 4,
                },
            },
            "additionalProperties": false,
        });
        let at_latest = build_doc_type("doc", schema.clone());
        let at_14 = build_doc_type_at("doc", schema, platform_version_14);
        let size = at_latest
            .as_ref()
            .max_size(PlatformVersion::latest())
            .expect("sized");
        assert_eq!(
            size,
            at_14.as_ref().max_size(platform_version_14).expect("sized")
        );
        // The title alone is 400 bytes, and nothing comes near the cap
        assert!(size > 400 && size < 1024, "{size}");
    }

    /// A type with permissions records `$editorId` on a revision another identity wrote, so
    /// both sizes count its bytes there, and on no other type. Protocol version 15 selects the
    /// same generations and its parser reads no permissions, so every type is sized there as it
    /// was before the bytes were counted.
    #[test]
    fn should_count_the_editor_id_only_on_a_type_with_permissions() {
        let schema = |permissions: bool| {
            let mut schema =
                note_schema(platform_value!({"type": "string", "maxLength": 100, "position": 0}));
            if permissions {
                schema
                    .insert(
                        "permissions".to_string(),
                        platform_value!({
                            "anyoneEdits": {
                                "roles": "$authenticated",
                                "actions": ["replace"],
                                "fields": ["*"],
                            }
                        }),
                    )
                    .expect("the schema is a map");
            }
            schema
        };
        let sizes = |permissions: bool, platform_version: &PlatformVersion| {
            let note = build_doc_type_at("note", schema(permissions), platform_version);
            (
                note.permissions().is_some(),
                note.max_size(platform_version).expect("sized"),
                note.estimated_size(platform_version).expect("estimated"),
            )
        };
        // 100 characters of up to 4 bytes; half of them, and the contract-version stamp
        let (max, estimated) = (400, 200 + CONTRACT_VERSION_STAMP_MAX_SIZE);

        let latest = PlatformVersion::latest();
        assert_eq!(sizes(false, latest), (false, max, estimated));
        assert_eq!(
            sizes(true, latest),
            (true, max + EDITOR_ID_SIZE, estimated + EDITOR_ID_SIZE)
        );
        let version_15 = PlatformVersion::get(15).expect("expected version 15");
        for permissions in [false, true] {
            assert_eq!(sizes(permissions, version_15), (false, max, estimated));
        }
    }

    // --------------------------------------------------------------
    // DocumentTypeBasicMethods::requires_revision / initial_revision
    // --------------------------------------------------------------
    #[test]
    fn requires_revision_false_when_immutable_non_transferable_and_no_trade_mode() {
        let schema = platform_value!({
            "type": "object",
            "documentsMutable": false,
            "transferable": 0_u64,
            "tradeMode": 0_u64,
            "properties": {
                "field_a": {"type": "string", "position": 0, "maxLength": 20_u32}
            },
            "additionalProperties": false,
        });
        let dt = build_doc_type("immutable_doc", schema);
        // Requires revision false => initial_revision must be None
        assert!(!dt.as_ref().requires_revision_ref());
        assert_eq!(dt.as_ref().initial_revision_ref(), None);
    }

    #[test]
    fn requires_revision_true_when_mutable() {
        let schema = platform_value!({
            "type": "object",
            "documentsMutable": true,
            "properties": {
                "field_a": {"type": "string", "position": 0, "maxLength": 20_u32}
            },
            "additionalProperties": false,
        });
        let dt = build_doc_type("mutable_doc", schema);
        assert!(dt.as_ref().requires_revision_ref());
        assert_eq!(dt.as_ref().initial_revision_ref(), Some(INITIAL_REVISION));
    }

    #[test]
    fn requires_revision_true_when_transferable_even_if_immutable() {
        let schema = platform_value!({
            "type": "object",
            "documentsMutable": false,
            "transferable": 1_u64,
            "properties": {
                "field_a": {"type": "string", "position": 0, "maxLength": 20_u32}
            },
            "additionalProperties": false,
        });
        let dt = build_doc_type("transferable_doc", schema);
        assert!(dt.as_ref().requires_revision_ref());
        assert_eq!(dt.as_ref().initial_revision_ref(), Some(INITIAL_REVISION));
    }

    #[test]
    fn requires_revision_true_when_trade_mode_seller_sets_price() {
        let schema = platform_value!({
            "type": "object",
            "documentsMutable": false,
            "tradeMode": 1_u64, // DirectPurchase -> seller_sets_price = true
            "properties": {
                "field_a": {"type": "string", "position": 0, "maxLength": 20_u32}
            },
            "additionalProperties": false,
        });
        let dt = build_doc_type("nft_doc", schema);
        assert!(dt.as_ref().requires_revision_ref());
    }

    // --------------------------------------------------------------
    // DocumentTypeBasicMethods::top_level_indices and
    // top_level_indices_of_contested_unique_indexes
    // --------------------------------------------------------------
    #[test]
    fn top_level_indices_returns_first_property_of_each_index() {
        let schema = platform_value!({
            "type": "object",
            "properties": {
                "first_name": {"type": "string", "position": 0, "maxLength": 60_u32},
                "last_name": {"type": "string", "position": 1, "maxLength": 60_u32}
            },
            "indices": [
                {
                    "name": "byFirst",
                    "properties": [{"first_name": "asc"}],
                },
                {
                    "name": "byLast",
                    "properties": [{"last_name": "asc"}],
                },
            ],
            "additionalProperties": false,
        });
        let dt = build_doc_type("person", schema);
        let dt_ref = dt.as_ref();
        let top: Vec<&IndexProperty> = dt_ref.top_level_indices_ref();
        // Two indices each contribute their first property
        assert_eq!(top.len(), 2);
        let names: Vec<&str> = top.iter().map(|p| p.name.as_str()).collect();
        assert!(names.contains(&"first_name"));
        assert!(names.contains(&"last_name"));
    }

    #[test]
    fn top_level_indices_of_contested_unique_indexes_excludes_non_contested() {
        let schema = platform_value!({
            "type": "object",
            "documentsMutable": false,
            "properties": {
                "first_name": {"type": "string", "position": 0, "maxLength": 60_u32},
                "last_name": {"type": "string", "position": 1, "maxLength": 60_u32}
            },
            "indices": [
                {
                    "name": "byFirst",
                    "properties": [{"first_name": "asc"}],
                },
                {
                    "name": "byLast",
                    "properties": [{"last_name": "asc"}],
                },
            ],
            "additionalProperties": false,
        });
        let dt = build_doc_type("person_no_contested", schema);
        let dt_ref = dt.as_ref();
        let contested = dt_ref.top_level_indices_of_contested_unique_indexes_ref();
        // Neither index is contested
        assert!(contested.is_empty());
    }

    // --------------------------------------------------------------
    // DocumentTypeBasicMethods::unique_id_for_document_field
    // --------------------------------------------------------------
    #[test]
    fn unique_id_for_document_field_concatenates_identifier_and_base_event() {
        let schema = platform_value!({
            "type": "object",
            "properties": {
                "field_a": {"type": "string", "position": 0, "maxLength": 20_u32}
            },
            "additionalProperties": false,
        });
        let dt = build_doc_type("events", schema);
        let dt_ref = dt.as_ref();
        let index_level = dt_ref.index_structure_ref();
        let base_event: [u8; 32] = [7; 32];
        let out = dt_ref.unique_id_for_document_field_ref(index_level, base_event);
        // Output must be 8 bytes (u64 identifier) + 32 bytes (base_event) = 40
        assert_eq!(out.len(), 8 + 32);
        // Last 32 bytes must match base_event exactly
        assert_eq!(&out[8..], &base_event);
        // First 8 bytes must be identifier BE bytes
        let id_bytes = index_level.identifier().to_be_bytes();
        assert_eq!(&out[..8], &id_bytes);
    }

    // --------------------------------------------------------------
    // DocumentTypeV0Methods::sanitize_document_properties
    // --------------------------------------------------------------
    #[test]
    fn sanitize_document_properties_converts_hex_bytearray_to_bytes() {
        let schema = platform_value!({
            "type": "object",
            "properties": {
                "payload": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 1_u32,
                    "maxItems": 64_u32,
                    "position": 0
                }
            },
            "additionalProperties": false,
        });
        let dt = build_doc_type("blob_doc", schema);
        // 4-byte hex string
        let mut props: BTreeMap<String, Value> = BTreeMap::new();
        props.insert("payload".to_string(), Value::Text("deadbeef".to_string()));

        dt.as_ref().sanitize_document_properties_ref(&mut props);

        let got = props.get("payload").unwrap();
        match got {
            Value::Bytes(bytes) => assert_eq!(bytes.as_slice(), &[0xde, 0xad, 0xbe, 0xef]),
            other => panic!("expected sanitized Bytes, got {:?}", other),
        }
    }

    #[test]
    fn sanitize_document_properties_converts_integer_array_bytearray_to_bytes() {
        // A binary property re-hydrated through a schemaless JSON layer (an edited
        // and replaced cached document) arrives as a plain array of numbers that
        // decode to wider Value integer variants (U64), not Value::U8. Sanitize must
        // normalize it to Value::Bytes so the strict binary serializer accepts it;
        // otherwise the replace fails with "not an array of bytes".
        let schema = platform_value!({
            "type": "object",
            "properties": {
                "payload": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 1_u32,
                    "maxItems": 64_u32,
                    "position": 0
                }
            },
            "additionalProperties": false,
        });
        let dt = build_doc_type("blob_doc", schema);
        let mut props: BTreeMap<String, Value> = BTreeMap::new();
        props.insert(
            "payload".to_string(),
            Value::Array(vec![
                Value::U64(0xde),
                Value::U64(0xad),
                Value::U64(0xbe),
                Value::U64(0xef),
            ]),
        );

        dt.as_ref().sanitize_document_properties_ref(&mut props);

        match props.get("payload").unwrap() {
            Value::Bytes(bytes) => assert_eq!(bytes.as_slice(), &[0xde, 0xad, 0xbe, 0xef]),
            other => panic!("expected sanitized Bytes, got {:?}", other),
        }
    }

    #[test]
    fn sanitize_document_properties_leaves_unknown_fields_untouched() {
        let schema = platform_value!({
            "type": "object",
            "properties": {
                "known": {"type": "string", "position": 0, "maxLength": 20_u32}
            },
            "additionalProperties": false,
        });
        let dt = build_doc_type("known_only", schema);
        let mut props: BTreeMap<String, Value> = BTreeMap::new();
        props.insert(
            "unknown_field".to_string(),
            Value::Text("abcdef".to_string()),
        );
        props.insert("known".to_string(), Value::Text("hello".to_string()));

        dt.as_ref().sanitize_document_properties_ref(&mut props);

        // unknown_field should be unchanged
        assert_eq!(
            props.get("unknown_field").unwrap(),
            &Value::Text("abcdef".to_string())
        );
        // known stays a string (no sanitization applies for String type)
        assert_eq!(
            props.get("known").unwrap(),
            &Value::Text("hello".to_string())
        );
    }

    // --------------------------------------------------------------
    // serialize_value_for_key / deserialize_value_for_key generations
    // --------------------------------------------------------------

    /// A `grade` type with an unsigned 8-bit `grade` (its bounds pick u8), a
    /// signed `delta` and a `name`, each indexed.
    fn grade_schema() -> Value {
        platform_value!({
            "type": "object",
            "indices": [
                {"name": "byGrade", "properties": [{"grade": "asc"}]},
                {"name": "byDelta", "properties": [{"delta": "asc"}]},
                {"name": "byName", "properties": [{"name": "asc"}]},
            ],
            "properties": {
                "grade": {"type": "integer", "minimum": 0, "maximum": 255, "position": 0},
                "delta": {"type": "integer", "minimum": -100, "maximum": 100, "position": 1},
                "name": {"type": "string", "maxLength": 20, "position": 2},
            },
            "required": ["grade", "delta", "name"],
            "additionalProperties": false,
        })
    }

    fn grade_key(value: u8, platform_version: &PlatformVersion) -> Vec<u8> {
        build_doc_type_at("grade", grade_schema(), platform_version)
            .as_ref()
            .serialize_value_for_key("grade", &Value::U8(value), platform_version)
            .expect("a u8 grade is keyed")
    }

    #[test]
    fn should_key_an_unsigned_property_with_its_top_bit_flipped_before_protocol_version_14() {
        let platform_version = PlatformVersion::get(13).expect("protocol version 13");
        assert_eq!(grade_key(100, platform_version), vec![0xE4]);
        assert_eq!(grade_key(200, platform_version), vec![0x48]);
        // The flip that puts 200 below 100
        assert!(grade_key(200, platform_version) < grade_key(100, platform_version));
    }

    /// A schema whose `[grade]` index sums `weight` (of the given schema),
    /// range-summably when `range_summable`, beside a `[grade, name]` index.
    fn summed_grade_schema(weight: Value, range_summable: bool) -> Value {
        platform_value!({
            "type": "object",
            "indices": [
                {
                    "name": "byGrade",
                    "properties": [{"grade": "asc"}],
                    "summable": "weight",
                    "rangeSummable": range_summable,
                },
                {"name": "byGradeName", "properties": [{"grade": "asc"}, {"name": "asc"}]},
            ],
            "properties": {
                "grade": {"type": "integer", "minimum": 0, "maximum": 255, "position": 0},
                "weight": weight,
                "name": {"type": "string", "maxLength": 20, "position": 2},
            },
            "required": ["grade", "weight", "name"],
            "additionalProperties": false,
        })
    }

    #[test]
    fn should_keep_generation_0_keys_for_a_property_ending_a_range_summable_index() {
        let platform_version = PlatformVersion::latest();
        let grade_200 = |weight: Value, range_summable: bool| {
            let document_type = build_doc_type_at(
                "score",
                summed_grade_schema(weight, range_summable),
                platform_version,
            );
            let document_type = document_type.as_ref();
            let key = document_type
                .serialize_value_for_key("grade", &Value::U8(200), platform_version)
                .expect("a u8 grade is keyed");
            // The conversions between the generations: the key as generation
            // 0 wrote it, and the generation-0 key as the current one writes it
            let in_generation_0 = document_type
                .tree_key_in_generation_0("grade", &key, platform_version)
                .expect("a key in generation 0");
            let from_generation_0 = document_type
                .tree_key_from_generation_0("grade", &[0x48], platform_version)
                .expect("a key from generation 0");
            (
                key,
                document_type.tree_keys_differ_between_generations("grade"),
                in_generation_0,
                from_generation_0,
            )
        };
        let signed =
            platform_value!({"type": "integer", "minimum": -10, "maximum": 10, "position": 1});
        let unsigned =
            platform_value!({"type": "integer", "minimum": 0, "maximum": 10, "position": 1});
        assert_eq!(
            grade_200(signed.clone(), true),
            (vec![0x48], false, vec![0x48], vec![0x48]),
            "range-summed: generation 0's key, which the conversions keep"
        );
        assert_eq!(
            grade_200(unsigned, true),
            (vec![0x48], false, vec![0x48], vec![0x48]),
            "range-summed values that are never negative by type: generation 0's key too"
        );
        assert_eq!(
            grade_200(signed, false),
            (vec![0xC8], true, vec![0x48], vec![0xC8]),
            "summed without range sums: generation 1's key"
        );
    }

    #[test]
    fn should_key_an_unsigned_property_in_value_order() {
        let platform_version = PlatformVersion::latest();
        assert_eq!(grade_key(100, platform_version), vec![100]);
        assert_eq!(grade_key(200, platform_version), vec![200]);
        let keys: Vec<Vec<u8>> = [0, 1, 127, 128, 200, 255]
            .into_iter()
            .map(|grade| grade_key(grade, platform_version))
            .collect();
        assert!(keys.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn should_key_signed_strings_and_system_fields_the_same_in_both_generations() {
        let old = PlatformVersion::get(13).expect("protocol version 13");
        let new = PlatformVersion::latest();
        let key = |name: &str, value: Value, platform_version: &PlatformVersion| {
            build_doc_type_at("grade", grade_schema(), platform_version)
                .as_ref()
                .serialize_value_for_key(name, &value, platform_version)
                .expect("the value is keyed")
        };
        for (name, value) in [
            ("delta", Value::I8(-5)),
            ("delta", Value::I8(5)),
            ("name", Value::Text("ann".to_string())),
            ("$createdAtBlockHeight", Value::U64(1_000)),
            ("$createdAtCoreBlockHeight", Value::U32(1_000)),
            ("$createdAt", Value::U64(1_700_000_000_000)),
        ] {
            assert_eq!(
                key(name, value.clone(), old),
                key(name, value, new),
                "{name}"
            );
        }
    }

    #[test]
    fn should_read_back_an_unsigned_key_in_each_generation() {
        for platform_version in [
            PlatformVersion::get(13).expect("protocol version 13"),
            PlatformVersion::latest(),
        ] {
            let document_type = build_doc_type_at("grade", grade_schema(), platform_version);
            for grade in [0u8, 127, 128, 255] {
                let key = document_type
                    .as_ref()
                    .serialize_value_for_key("grade", &Value::U8(grade), platform_version)
                    .expect("a u8 grade is keyed");
                assert_eq!(
                    document_type
                        .as_ref()
                        .deserialize_value_for_key("grade", &key, platform_version)
                        .expect("the key reads back"),
                    Value::U8(grade),
                    "protocol version {}",
                    platform_version.protocol_version
                );
            }
        }
    }

    #[test]
    fn should_key_a_vote_poll_value_as_generation_0_in_every_version() {
        for platform_version in [
            PlatformVersion::get(13).expect("protocol version 13"),
            PlatformVersion::latest(),
        ] {
            let document_type = build_doc_type_at("grade", grade_schema(), platform_version);
            let key = document_type
                .as_ref()
                .serialize_value_for_vote_poll_key("grade", &Value::U8(200))
                .expect("a u8 grade is keyed");
            assert_eq!(key, vec![0x48], "the generation-0 key of 200");
            assert_eq!(
                document_type
                    .as_ref()
                    .deserialize_value_for_vote_poll_key("grade", &key)
                    .expect("the key reads back"),
                Value::U8(200)
            );
        }
    }

    #[test]
    fn should_convert_keys_between_generation_0_and_the_version_generation() {
        let old = PlatformVersion::get(13).expect("protocol version 13");
        let new = PlatformVersion::latest();
        let at = |platform_version| build_doc_type_at("grade", grade_schema(), platform_version);
        // Generation 0 is the key generation before protocol version 14
        assert_eq!(
            at(old)
                .as_ref()
                .tree_key_from_generation_0("grade", &[0x48], old)
                .expect("converts"),
            vec![0x48]
        );
        assert_eq!(
            at(new)
                .as_ref()
                .tree_key_from_generation_0("grade", &[0x48], new)
                .expect("converts"),
            vec![200]
        );
        assert_eq!(
            at(new)
                .as_ref()
                .tree_key_in_generation_0("grade", &[200], new)
                .expect("converts"),
            vec![0x48]
        );
        // A signed property and a system field keep their keys
        let delta = DocumentPropertyType::encode_i8(-5);
        assert_eq!(
            at(new)
                .as_ref()
                .tree_key_from_generation_0("delta", &delta, new)
                .expect("converts"),
            delta
        );
        let height = DocumentPropertyType::encode_u64(1_000);
        assert_eq!(
            at(new)
                .as_ref()
                .tree_key_from_generation_0("$createdAtBlockHeight", &height, new)
                .expect("converts"),
            height
        );
        assert!(at(new)
            .as_ref()
            .tree_keys_differ_between_generations("grade"));
        assert!(!at(new)
            .as_ref()
            .tree_keys_differ_between_generations("delta"));
        assert!(!at(new)
            .as_ref()
            .tree_keys_differ_between_generations("$createdAtBlockHeight"));
    }

    #[test]
    fn should_refuse_an_unsigned_key_of_the_wrong_width() {
        let platform_version = PlatformVersion::latest();
        let document_type = build_doc_type_at("grade", grade_schema(), platform_version);
        assert!(document_type
            .as_ref()
            .deserialize_value_for_key("grade", &[1, 2], platform_version)
            .is_err());
    }

    // --------------------------------------------------------------
    // serialize_value_for_key: identifiers written as base 58 text
    // --------------------------------------------------------------

    /// A `target` type with an identifier `target` and a list of identifiers `targets`, each
    /// indexed.
    fn target_schema() -> Value {
        platform_value!({
            "type": "object",
            "indices": [
                {"name": "byTarget", "properties": [{"target": "asc"}]},
                {"name": "byTargets", "properties": [{"targets": "asc"}]},
            ],
            "properties": {
                "target": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 32,
                    "maxItems": 32,
                    "contentMediaType": "application/x.dash.dpp.identifier",
                    "position": 0,
                },
                "targets": {
                    "type": "array",
                    "items": {
                        "type": "array",
                        "byteArray": true,
                        "minItems": 32,
                        "maxItems": 32,
                        "contentMediaType": "application/x.dash.dpp.identifier",
                    },
                    "maxItems": 4,
                    "position": 1,
                },
            },
            "additionalProperties": false,
        })
    }

    /// The key an identifier index property gives `value` by decoding it in full, refused past
    /// the longest index key, as every protocol version keyed it before identifier texts were
    /// bounded.
    fn decoded_index_key(value: &Value) -> Result<Vec<u8>, ProtocolError> {
        let key = DocumentPropertyType::Identifier.encode_value_for_tree_keys(value)?;
        if key.len() > MAX_INDEX_SIZE {
            return Err(ProtocolError::DataContractError(
                DataContractError::FieldRequirementUnmet(
                    "value must be less than 256 bytes long".to_string(),
                ),
            ));
        }
        Ok(key)
    }

    /// The key `$ownerId` gives `value` by decoding it in full, refused unless it is 32 bytes,
    /// as every protocol version keyed it before identifier texts were bounded.
    fn decoded_system_identifier_key(value: &Value) -> Result<Vec<u8>, ProtocolError> {
        let key = value
            .to_identifier_bytes()
            .map_err(ProtocolError::ValueError)?;
        if key.len() != 32 {
            return Err(ProtocolError::DataContractError(
                DataContractError::FieldRequirementUnmet(
                    "expected system value to be 32 bytes long".to_string(),
                ),
            ));
        }
        Ok(key)
    }

    /// Long identifier texts in two shapes, each as a text of 2,000 characters, short enough to
    /// decode in full, and as one of a million, which a full decode would take minutes on: in
    /// base 58, which decodes to far more than 255 bytes, and ending in `0`, which base 58 does
    /// not write. Each pair is refused alike, as every text of its shape past the bounds is, so
    /// a keying that decoded the long one would not finish a test run.
    fn long_identifier_texts() -> [(Value, Value); 2] {
        [
            (
                Value::Text("2".repeat(2_000)),
                Value::Text("2".repeat(1_000_000)),
            ),
            (
                Value::Text(format!("{}0", "2".repeat(1_999))),
                Value::Text(format!("{}0", "2".repeat(999_999))),
            ),
        ]
    }

    /// A text too long to be any index key is refused with the error decoding it gives, by
    /// every protocol version, without decoding it: base 58 decoding takes time quadratic in a
    /// text's length.
    #[test]
    fn should_refuse_an_identifier_text_too_long_for_an_index_key_as_decoding_it_does() {
        let document_type = build_doc_type("target", target_schema());
        let document_type = document_type.as_ref();
        for (decodable, value) in long_identifier_texts() {
            let decoded = format!("{:?}", decoded_index_key(&decodable));
            assert!(decoded.starts_with("Err("), "{decoded}");
            assert_eq!(
                format!(
                    "{:?}",
                    document_type.serialize_value_for_vote_poll_key("target", &decodable)
                ),
                decoded
            );
            assert_eq!(
                format!(
                    "{:?}",
                    document_type.serialize_value_for_vote_poll_key("target", &value)
                ),
                decoded
            );
            for protocol_version in [13, 14, PlatformVersion::latest().protocol_version] {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("the protocol version");
                // Generation 1 (protocol version 14) keys a list by each element
                let names: &[&str] = if protocol_version >= 14 {
                    &["target", "targets"]
                } else {
                    &["target"]
                };
                for name in names {
                    for value in [&decodable, &value] {
                        assert_eq!(
                            format!(
                                "{:?}",
                                document_type.serialize_value_for_key(
                                    name,
                                    value,
                                    platform_version
                                )
                            ),
                            decoded,
                            "{name} at {protocol_version}"
                        );
                    }
                }
            }
        }
    }

    /// A system identifier (`$ownerId`) keys only 32 bytes, and a text longer than any
    /// identifier's base 58 form is refused with the error decoding it gives, without decoding
    /// it.
    #[test]
    fn should_refuse_a_system_identifier_text_too_long_to_be_an_identifier_as_decoding_it_does() {
        let document_type = build_doc_type("target", target_schema());
        let document_type = document_type.as_ref();
        for (decodable, value) in long_identifier_texts() {
            let decoded = format!("{:?}", decoded_system_identifier_key(&decodable));
            assert!(decoded.starts_with("Err("), "{decoded}");
            for protocol_version in [13, 14, PlatformVersion::latest().protocol_version] {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("the protocol version");
                for value in [&decodable, &value] {
                    assert_eq!(
                        format!(
                            "{:?}",
                            document_type.serialize_value_for_key(
                                "$ownerId",
                                value,
                                platform_version
                            )
                        ),
                        decoded,
                        "at {protocol_version}"
                    );
                }
            }
        }
    }

    /// For each count of leading `1`s, the text decoding to the fewest bytes is `1` that many
    /// times, `2`, then `1`s (see `MAX_BASE58_INDEX_KEY_LENGTH`): one character past the bound,
    /// every one of them decodes to more than an index key holds.
    #[test]
    fn should_decode_no_text_longer_than_the_bound_to_an_index_key() {
        let length = MAX_BASE58_INDEX_KEY_LENGTH + 1;
        for leading_ones in 0..=length {
            let text = if leading_ones == length {
                "1".repeat(length)
            } else {
                format!(
                    "{}2{}",
                    "1".repeat(leading_ones),
                    "1".repeat(length - leading_ones - 1)
                )
            };
            let decoded = bs58::decode(&text).into_vec().expect("a base 58 text");
            assert!(
                decoded.len() > MAX_INDEX_SIZE,
                "{} leading ones",
                leading_ones
            );
        }
        let at_the_bound = format!("2{}", "1".repeat(MAX_BASE58_INDEX_KEY_LENGTH - 1));
        assert_eq!(
            bs58::decode(at_the_bound).into_vec().map(|key| key.len()),
            Ok(MAX_INDEX_SIZE)
        );
    }

    /// Texts at the bounds key as decoding them in full keys them: the longest a 32-byte
    /// identifier is written in, one character more, an index key of 255 bytes from a text of
    /// 349 characters, and one character more.
    #[test]
    fn should_key_identifier_texts_at_the_bounds_as_decoding_them_does() {
        let document_type = build_doc_type("target", target_schema());
        let document_type = document_type.as_ref();
        let platform_version = PlatformVersion::latest();
        let largest_identifier = Value::Text(bs58::encode([0xFF; 32]).into_string());
        let past_largest_identifier = Value::Text(format!("2{}", "1".repeat(44)));
        let largest_index_key = Value::Text(format!("2{}", "1".repeat(348)));
        let past_largest_index_key = Value::Text(format!("2{}", "1".repeat(349)));
        assert_eq!(
            decoded_index_key(&largest_index_key)
                .map(|key| key.len())
                .ok(),
            Some(255)
        );
        for value in [
            &largest_identifier,
            &past_largest_identifier,
            &largest_index_key,
            &past_largest_index_key,
        ] {
            assert_eq!(
                format!(
                    "{:?}",
                    document_type.serialize_value_for_key("target", value, platform_version)
                ),
                format!("{:?}", decoded_index_key(value)),
                "{value:?}"
            );
            assert_eq!(
                format!(
                    "{:?}",
                    document_type.serialize_value_for_key("$ownerId", value, platform_version)
                ),
                format!("{:?}", decoded_system_identifier_key(value)),
                "{value:?}"
            );
        }
    }

    // --------------------------------------------------------------
    // Helper extensions so we can dispatch to the underlying
    // DocumentTypeV0/V1 via the enum without exposing new API.
    // (Implemented inline for the tests.)
    // --------------------------------------------------------------
    trait DocumentTypeTestHelpers {
        fn requires_revision_ref(&self) -> bool;
        fn initial_revision_ref(&self) -> Option<Revision>;
        fn top_level_indices_ref(&self) -> Vec<&IndexProperty>;
        fn top_level_indices_of_contested_unique_indexes_ref(&self) -> Vec<&IndexProperty>;
        fn index_structure_ref(&self) -> &IndexLevel;
        fn unique_id_for_document_field_ref(
            &self,
            index_level: &IndexLevel,
            base_event: [u8; 32],
        ) -> Vec<u8>;
        fn sanitize_document_properties_ref(&self, properties: &mut BTreeMap<String, Value>);
    }

    impl<'a> DocumentTypeTestHelpers for crate::data_contract::document_type::DocumentTypeRef<'a> {
        fn requires_revision_ref(&self) -> bool {
            match self {
                crate::data_contract::document_type::DocumentTypeRef::V0(v0) => {
                    v0.requires_revision()
                }
                crate::data_contract::document_type::DocumentTypeRef::V1(v1) => {
                    v1.requires_revision()
                }
                crate::data_contract::document_type::DocumentTypeRef::V2(v2) => {
                    v2.requires_revision()
                }
            }
        }

        fn initial_revision_ref(&self) -> Option<Revision> {
            match self {
                crate::data_contract::document_type::DocumentTypeRef::V0(v0) => {
                    v0.initial_revision()
                }
                crate::data_contract::document_type::DocumentTypeRef::V1(v1) => {
                    v1.initial_revision()
                }
                crate::data_contract::document_type::DocumentTypeRef::V2(v2) => {
                    v2.initial_revision()
                }
            }
        }

        fn top_level_indices_ref(&self) -> Vec<&IndexProperty> {
            match self {
                crate::data_contract::document_type::DocumentTypeRef::V0(v0) => {
                    v0.top_level_indices()
                }
                crate::data_contract::document_type::DocumentTypeRef::V1(v1) => {
                    v1.top_level_indices()
                }
                crate::data_contract::document_type::DocumentTypeRef::V2(v2) => {
                    v2.top_level_indices()
                }
            }
        }

        fn top_level_indices_of_contested_unique_indexes_ref(&self) -> Vec<&IndexProperty> {
            match self {
                crate::data_contract::document_type::DocumentTypeRef::V0(v0) => {
                    v0.top_level_indices_of_contested_unique_indexes()
                }
                crate::data_contract::document_type::DocumentTypeRef::V1(v1) => {
                    v1.top_level_indices_of_contested_unique_indexes()
                }
                crate::data_contract::document_type::DocumentTypeRef::V2(v2) => {
                    v2.top_level_indices_of_contested_unique_indexes()
                }
            }
        }

        fn index_structure_ref(&self) -> &IndexLevel {
            use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
            match self {
                crate::data_contract::document_type::DocumentTypeRef::V0(v0) => {
                    v0.index_structure()
                }
                crate::data_contract::document_type::DocumentTypeRef::V1(v1) => {
                    v1.index_structure()
                }
                crate::data_contract::document_type::DocumentTypeRef::V2(v2) => {
                    v2.index_structure()
                }
            }
        }

        fn unique_id_for_document_field_ref(
            &self,
            index_level: &IndexLevel,
            base_event: [u8; 32],
        ) -> Vec<u8> {
            match self {
                crate::data_contract::document_type::DocumentTypeRef::V0(v0) => {
                    v0.unique_id_for_document_field(index_level, base_event)
                }
                crate::data_contract::document_type::DocumentTypeRef::V1(v1) => {
                    v1.unique_id_for_document_field(index_level, base_event)
                }
                crate::data_contract::document_type::DocumentTypeRef::V2(v2) => {
                    v2.unique_id_for_document_field(index_level, base_event)
                }
            }
        }

        fn sanitize_document_properties_ref(&self, properties: &mut BTreeMap<String, Value>) {
            match self {
                crate::data_contract::document_type::DocumentTypeRef::V0(v0) => {
                    v0.sanitize_document_properties(properties)
                }
                crate::data_contract::document_type::DocumentTypeRef::V1(v1) => {
                    v1.sanitize_document_properties(properties)
                }
                crate::data_contract::document_type::DocumentTypeRef::V2(v2) => {
                    v2.sanitize_document_properties(properties)
                }
            }
        }
    }
}
