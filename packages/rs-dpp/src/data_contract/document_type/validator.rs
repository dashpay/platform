#[cfg(feature = "legacy-schema-validation")]
use crate::consensus::ConsensusError;
#[cfg(feature = "legacy-schema-validation")]
use crate::data_contract::document_type::schema::legacy_schema::{LegacySchema, Refusal};
#[cfg(feature = "validation-schema")]
use crate::data_contract::document_type::schema::validation_schema::DocumentSchemaValidator;
#[cfg(feature = "validation-schema")]
use crate::data_contract::document_type::serialized_version::v0::EncodedValidationSchema;
#[cfg(feature = "validation-schema")]
use crate::data_contract::errors::DataContractError;
#[cfg(feature = "legacy-schema-validation")]
use crate::validation::SimpleConsensusValidationResult;
#[cfg(feature = "legacy-schema-validation")]
use crate::ProtocolError;
#[cfg(feature = "validation-schema")]
use platform_version::version::FeatureVersion;
#[cfg(feature = "legacy-schema-validation")]
use serde_json::Value as JsonValue;
use std::fmt;
#[cfg(feature = "validation-schema")]
use std::sync::Arc;
#[cfg(any(feature = "validation-schema", feature = "legacy-schema-validation"))]
use std::sync::OnceLock;

/// What a document type's documents are checked against, built on demand from the type's
/// schema, so there is no need to compare it.
///
/// In a build with the `legacy-schema-validation` feature, a node's, it holds the schema
/// compiled as protocol versions 1 to 14 hold a document to it (`LegacySchemaSlot`):
/// registration under one of those versions leaves there the schema as it compiled it, a
/// clone resets it, and the first document to find it empty builds it. Beside it, it holds
/// the native validator of protocol version 15 and later, built on
/// demand the same way, or the refusal of a document type's schema that has no validation schema, whose
/// documents protocol version 15 refuses: for each generation of the validation
/// schema's builder (`validation_schema`), one slot for each way it reads a `type` that
/// names an integer type (`integer_type_names`). Registration fills the slot when it checks the
/// schema, so the same build serves document validation and the type's stored form.
///
/// A document type read back from its stored, compiled form also holds what it was stored with
/// to check its documents ([`LoadedValidationSchema`]). That one is data, not a cache: `Clone`
/// keeps it, so its documents keep being checked as the version that stored it checks them.
/// `PartialEq` and `Debug` leave it out: equality compares what a document type declares, not
/// how its documents are checked. A type read back from state equals the type parsed from the
/// same schema even where the two check documents differently, the read-back one with the
/// builder generation of the version that stored it, or refusing its documents where that
/// version built no validation schema. Drive relies on it: rebuilding a system contract's
/// document types (`Drive::apply_contract_rebuilding_document_types`) leaves a type whose
/// stored form equals the new one as it is, so running it again over its own result deletes
/// nothing; if a type read back from compiled storage never equaled a parsed one, every run
/// would delete its documents again. To compare how two types check their documents, compare
/// their `loaded_validation_schema()` as well.
pub struct StatelessJsonSchemaLazyValidator {
    #[cfg(feature = "legacy-schema-validation")]
    legacy: LegacySchemaSlot,
    #[cfg(feature = "validation-schema")]
    native: [[NativeValidatorSlot; 2]; 1],
    #[cfg(feature = "validation-schema")]
    loaded: Option<Arc<LoadedValidationSchema>>,
}

/// What a document type read back from its stored form was stored with to check its
/// documents: the typed validation schema, as stored, and the generation of the validation
/// schema's builder that built it; or the refusal of its documents, when the builder of the
/// version that stored it refused its schema, or that version selected no builder. Either way
/// they are checked as that version checks them, at every later version: a later builder that
/// would accept the schema does not make them valid.
#[cfg(feature = "validation-schema")]
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum LoadedValidationSchema {
    /// Built by builder `generation`; `schema` is its encoding, decoded on first use.
    Built {
        generation: FeatureVersion,
        schema: EncodedValidationSchema,
    },
    /// Refused by builder `generation`, or, with none, because the version that stored the
    /// type selected no builder.
    Refused {
        generation: Option<FeatureVersion>,
        refusal: DataContractError,
    },
}

/// What document validation builds of a document type's schema with one generation of the
/// validation schema's builder: the native validator, or the refusal of the schema.
#[cfg(feature = "validation-schema")]
pub(crate) type NativeValidatorSlot = OnceLock<Result<DocumentSchemaValidator, DataContractError>>;

/// A document type's schema compiled as protocol versions 1 to 14 compile it to check a
/// document ([`LegacySchema`]), or its refusal: built by the first document that reaches the
/// type and kept.
#[cfg(feature = "legacy-schema-validation")]
pub(crate) type LegacySchemaSlot = OnceLock<Result<LegacySchema, Refusal>>;

impl Default for StatelessJsonSchemaLazyValidator {
    fn default() -> Self {
        Self::new()
    }
}

impl StatelessJsonSchemaLazyValidator {
    pub fn new() -> Self {
        Self {
            #[cfg(feature = "legacy-schema-validation")]
            legacy: OnceLock::new(),
            #[cfg(feature = "validation-schema")]
            native: [[OnceLock::new(), OnceLock::new()]],
            #[cfg(feature = "validation-schema")]
            loaded: None,
        }
    }

    /// The validator of a document type read back from its stored form with `loaded`, what it
    /// was stored with to check its documents.
    #[cfg(feature = "validation-schema")]
    pub(crate) fn with_loaded_validation_schema(loaded: LoadedValidationSchema) -> Self {
        Self {
            #[cfg(feature = "legacy-schema-validation")]
            legacy: OnceLock::new(),
            native: [[OnceLock::new(), OnceLock::new()]],
            loaded: Some(Arc::new(loaded)),
        }
    }

    /// What the document type was read back with from its stored form to check its documents,
    /// `None` for a document type parsed from its schema.
    #[cfg(feature = "validation-schema")]
    pub(crate) fn loaded_validation_schema(&self) -> Option<&LoadedValidationSchema> {
        self.loaded.as_deref()
    }

    /// The slot of builder generation `generation`, `None` for a generation without one,
    /// reading a `type` that names an integer type (`integer_type_names`) or refusing it.
    /// Each generation keeps what it builds apart, so a protocol version selecting another
    /// generation never reads a validator the first built. Generation 0 builds two ways:
    /// protocol version 15 refuses a `type` that names an integer type, and protocol version
    /// 16 reads it. Each way has its own slot, so what one protocol version built, or
    /// refused, is never what the other reads, whichever asked first.
    #[cfg(feature = "validation-schema")]
    pub(crate) fn native(
        &self,
        generation: FeatureVersion,
        integer_type_names: bool,
    ) -> Option<&NativeValidatorSlot> {
        self.native
            .get(usize::from(generation))
            .map(|slots| &slots[usize::from(integer_type_names)])
    }

    /// Keeps `schema`, the type's schema as registration through protocol version 14 compiled
    /// it, with patterns under the size limit of registration: the documents checked on this
    /// very type, before any clone of it, are held to it as those versions held them. A type
    /// read back from state has none, and compiles its own on its first document.
    #[cfg(feature = "legacy-schema-validation")]
    pub(crate) fn keep_legacy_schema(&self, schema: LegacySchema) {
        // A schema kept already stays: a type is registered once
        let _ = self.legacy.set(Ok(schema));
    }

    /// Holds `document`, the validating JSON of a document's properties, to the type's schema
    /// as `validate_document` 0 and 1 (protocol versions 1 to 14) hold it: to the schema
    /// registration left ([`Self::keep_legacy_schema`]), or else to the enriched schema
    /// `root` gives, compiled as a contract read back from state is, with patterns under the
    /// `regex` crate's default size limit, by the first document that reaches the type, and
    /// kept. A document that breaks the schema gets a [`JsonSchemaError`] in the result; a
    /// schema that does not compile is an error, as it was, each time.
    ///
    /// [`JsonSchemaError`]: crate::consensus::basic::json_schema_error::JsonSchemaError
    #[cfg(feature = "legacy-schema-validation")]
    pub(crate) fn check_against_legacy_schema(
        &self,
        root: impl FnOnce() -> Result<JsonValue, ProtocolError>,
        document: &JsonValue,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let compiled = match self.legacy.get() {
            Some(compiled) => compiled,
            None => {
                let compiled = LegacySchema::compile(root()?, None);
                self.legacy.get_or_init(|| compiled)
            }
        };
        match compiled {
            Ok(schema) => Ok(match schema.validate(document) {
                Ok(()) => SimpleConsensusValidationResult::new(),
                Err(violation) => SimpleConsensusValidationResult::new_with_error(violation.into()),
            }),
            Err(refusal) => Err(ProtocolError::ConsensusError(Box::new(
                ConsensusError::from(refusal.clone()),
            ))),
        }
    }
}

/// Prints its name alone: what it holds is built of the document type's schema, which
/// `PartialEq` leaves out too, so a document type prints the same whether or not any of it
/// is built yet.
impl fmt::Debug for StatelessJsonSchemaLazyValidator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StatelessJsonSchemaLazyValidator")
    }
}

/// Always equal: the validators are caches built from the document type's schema, and the
/// stored validation schema is left out so equality compares what a document type declares
/// (see [`StatelessJsonSchemaLazyValidator`]).
impl PartialEq for StatelessJsonSchemaLazyValidator {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

/// Keeps the native validators built so far, which share their validation schema, and the
/// stored typed validation schema, which is data; resets the schema compiled for protocol
/// versions 1 to 14, which is built again on first use. A clone holds the same schema, so what was built of it holds for the
/// clone too; a document type whose schema changes in place drops what was built
/// (`DocumentTypeV0MutGetters::schema_mut`).
impl Clone for StatelessJsonSchemaLazyValidator {
    fn clone(&self) -> Self {
        Self {
            #[cfg(feature = "legacy-schema-validation")]
            legacy: OnceLock::new(),
            #[cfg(feature = "validation-schema")]
            native: self.native.clone(),
            #[cfg(feature = "validation-schema")]
            loaded: self.loaded.clone(),
        }
    }

    fn clone_from(&mut self, source: &Self) {
        *self = source.clone();
    }
}
