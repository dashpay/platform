use crate::error::Error;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use dpp::block::epoch::Epoch;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::methods::DocumentTypeV0Methods;
use dpp::data_contract::document_type::{
    DocumentPropertyType, DocumentReferenceLookup, DocumentTypeRef, LookupHashKey,
};
use dpp::data_contract::DataContract;
use dpp::document::{Document, DocumentV0Getters};
use dpp::fee::fee_result::FeeResult;
use dpp::platform_value::{Identifier, Value};
use dpp::state_transition::batch_transition::batched_transition::document_transition::{
    DocumentTransition, DocumentTransitionV0Methods,
};
use dpp::validation::ConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::drive::document::query::query_contested_documents_storage::QueryContestedDocumentsOutcomeV0Methods;
use drive::drive::document::query::QueryDocumentsOutcomeV0Methods;
use drive::drive::document::query::QueryDocumentsWithFlagsOutcomeV0Methods;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;
use drive::query::drive_contested_document_query::{
    DriveContestedDocumentQuery, PrimaryContestedInternalClauses,
};
use drive::query::{DriveDocumentQuery, InternalClauses, OrderClause, WhereClause, WhereOperator};
use drive::util::storage_flags::StorageFlags;
use std::collections::BTreeMap;

// ============================================================================
// fetch_documents_for_transitions_knowing_contract_and_document_type
// ============================================================================

/// Versioned facade for `fetch_documents_for_transitions_knowing_contract_and_document_type`.
///
/// Dispatches on the per-helper version field on
/// `DriveAbciDocumentsStateTransitionValidationVersions`:
/// - v0 (PROTOCOL_VERSION_11 and below) — byte-identical to pre-PR.
///   `epoch` and `execution_context` arguments are unused. No fees billed.
/// - v1 (PROTOCOL_VERSION_12+) — passes `Some(epoch)` to `query_documents`
///   and bills the cost via `execution_context.add_operation`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn fetch_documents_for_transitions_knowing_contract_and_document_type(
    drive: &Drive,
    contract: &DataContract,
    document_type: DocumentTypeRef,
    transitions: &[&DocumentTransition],
    epoch: &Epoch,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<Vec<Document>>, Error> {
    match platform_version
        .drive_abci
        .validation_and_processing
        .state_transitions
        .batch_state_transition
        .fetch_documents_for_transitions_knowing_contract_and_document_type
    {
        0 => fetch_documents_for_transitions_knowing_contract_and_document_type_v0(
            drive,
            contract,
            document_type,
            transitions,
            transaction,
            platform_version,
        ),
        1 => fetch_documents_for_transitions_knowing_contract_and_document_type_v1(
            drive,
            contract,
            document_type,
            transitions,
            epoch,
            execution_context,
            transaction,
            platform_version,
        ),
        version => Err(Error::Execution(
            crate::error::execution::ExecutionError::UnknownVersionMismatch {
                method: "fetch_documents_for_transitions_knowing_contract_and_document_type"
                    .to_string(),
                known_versions: vec![0, 1],
                received: version,
            },
        )),
    }
}

/// PROTOCOL_VERSION_11 byte-identical implementation. Passes `epoch=None`
/// to `query_documents`, ignores `execution_context`, never bills.
/// Body matches pre-PR (v3.1-dev).
fn fetch_documents_for_transitions_knowing_contract_and_document_type_v0(
    drive: &Drive,
    contract: &DataContract,
    document_type: DocumentTypeRef,
    transitions: &[&DocumentTransition],
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<Vec<Document>>, Error> {
    if transitions.is_empty() {
        return Ok(ConsensusValidationResult::new_with_data(vec![]));
    }

    let ids: Vec<Value> = transitions
        .iter()
        .map(|dt| Value::Identifier(dt.get_id().to_buffer()))
        .collect();

    let drive_query = DriveDocumentQuery {
        contract,
        document_type,
        internal_clauses: InternalClauses {
            primary_key_in_clause: Some(WhereClause {
                field: "$id".to_string(),
                operator: WhereOperator::In,
                value: Value::Array(ids),
            }),
            primary_key_equal_clause: None,
            in_clauses: Vec::new(),
            range_clause: None,
            equal_clauses: Default::default(),
        },
        offset: None,
        limit: Some(transitions.len() as u16),
        order_by: Default::default(),
        start_at: None,
        start_at_included: false,
        block_time_ms: None,
        resolved_time_ranges: vec![],
        sub_queries: vec![],
    };

    // todo: deal with cost of this operation
    let documents_outcome = drive.query_documents(
        drive_query,
        None,
        false,
        transaction,
        Some(platform_version.protocol_version),
    )?;

    Ok(ConsensusValidationResult::new_with_data(
        documents_outcome.documents_owned(),
    ))
}

/// PROTOCOL_VERSION_12+ implementation. Passes `Some(epoch)` to
/// `query_documents` so the real grovedb cost is computed; bills it via
/// `execution_context.add_operation`. Documents returned are
/// epoch-independent — same as v0.
#[allow(clippy::too_many_arguments)]
fn fetch_documents_for_transitions_knowing_contract_and_document_type_v1(
    drive: &Drive,
    contract: &DataContract,
    document_type: DocumentTypeRef,
    transitions: &[&DocumentTransition],
    epoch: &Epoch,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<Vec<Document>>, Error> {
    if transitions.is_empty() {
        return Ok(ConsensusValidationResult::new_with_data(vec![]));
    }

    let ids: Vec<Value> = transitions
        .iter()
        .map(|dt| Value::Identifier(dt.get_id().to_buffer()))
        .collect();

    let drive_query = DriveDocumentQuery {
        contract,
        document_type,
        internal_clauses: InternalClauses {
            primary_key_in_clause: Some(WhereClause {
                field: "$id".to_string(),
                operator: WhereOperator::In,
                value: Value::Array(ids),
            }),
            primary_key_equal_clause: None,
            in_clauses: Vec::new(),
            range_clause: None,
            equal_clauses: Default::default(),
        },
        offset: None,
        limit: Some(transitions.len() as u16),
        order_by: Default::default(),
        start_at: None,
        start_at_included: false,
        block_time_ms: None,
        resolved_time_ranges: vec![],
        sub_queries: vec![],
    };

    // Diff vs `_v0`: epoch is `Some(...)` and the cost is billed via
    // add_operation on the outer execution_context.
    let documents_outcome = drive.query_documents(
        drive_query,
        Some(epoch),
        false,
        transaction,
        Some(platform_version.protocol_version),
    )?;
    execution_context.add_operation(ValidationOperation::PrecalculatedOperation(FeeResult {
        storage_fee: 0,
        processing_fee: documents_outcome.cost(),
        fee_refunds: Default::default(),
        removed_bytes_from_system: 0,
        lifetime_storage_fees: Default::default(),
        archive_fee: 0,
    }));

    Ok(ConsensusValidationResult::new_with_data(
        documents_outcome.documents_owned(),
    ))
}

// ============================================================================
// fetch_document_with_id
// ============================================================================

/// Versioned facade for `fetch_document_with_id`.
///
/// Dispatches on the per-helper version field on
/// `DriveAbciDocumentsStateTransitionValidationVersions`:
/// - v0 (PROTOCOL_VERSION_11 and below) — byte-identical to pre-PR.
///   Calls `_v0` (returns `(Option<Document>, FeeResult)` with a zero-cost
///   FeeResult), adds the zero-fee FeeResult to `execution_context` via
///   `add_operation` — matching the pre-PR caller's behavior exactly.
/// - v1 (PROTOCOL_VERSION_12+) — calls `_v1` which passes `Some(epoch)`
///   for the real grovedb cost and bills internally.
#[allow(clippy::too_many_arguments)]
pub(crate) fn fetch_document_with_id(
    drive: &Drive,
    contract: &DataContract,
    document_type: DocumentTypeRef,
    id: Identifier,
    epoch: &Epoch,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<Option<Document>, Error> {
    match platform_version
        .drive_abci
        .validation_and_processing
        .state_transitions
        .batch_state_transition
        .fetch_document_with_id
    {
        0 => {
            // Preserve pre-PR caller semantics: the caller used to call
            // `add_operation(PrecalculatedOperation(fee_result))` with
            // the (always-zero) FeeResult returned by the old fn. We
            // emulate that here so the operations_slice on v0 has the
            // same shape as pre-PR.
            let (document, fee_result) = fetch_document_with_id_v0(
                drive,
                contract,
                document_type,
                id,
                transaction,
                platform_version,
            )?;
            execution_context
                .add_operation(ValidationOperation::PrecalculatedOperation(fee_result));
            Ok(document)
        }
        1 => fetch_document_with_id_v1(
            drive,
            contract,
            document_type,
            id,
            epoch,
            execution_context,
            transaction,
            platform_version,
        ),
        version => Err(Error::Execution(
            crate::error::execution::ExecutionError::UnknownVersionMismatch {
                method: "fetch_document_with_id".to_string(),
                known_versions: vec![0, 1],
                received: version,
            },
        )),
    }
}

/// PROTOCOL_VERSION_11 byte-identical implementation. Passes `epoch=None`
/// to `query_documents` (cost hard-coded to 0). Returns `(Option<Document>,
/// FeeResult)` with `processing_fee=0` — matches pre-PR (v3.1-dev) signature
/// and behavior exactly.
fn fetch_document_with_id_v0(
    drive: &Drive,
    contract: &DataContract,
    document_type: DocumentTypeRef,
    id: Identifier,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<(Option<Document>, FeeResult), Error> {
    let drive_query = DriveDocumentQuery {
        contract,
        document_type,
        internal_clauses: InternalClauses {
            primary_key_in_clause: None,
            primary_key_equal_clause: Some(WhereClause {
                field: "$id".to_string(),
                operator: WhereOperator::Equal,
                value: Value::Identifier(id.to_buffer()),
            }),
            in_clauses: Vec::new(),
            range_clause: None,
            equal_clauses: Default::default(),
        },
        offset: None,
        limit: Some(1),
        order_by: Default::default(),
        start_at: None,
        start_at_included: false,
        block_time_ms: None,
        resolved_time_ranges: vec![],
        sub_queries: vec![],
    };

    // todo: deal with cost of this operation
    let documents_outcome = drive.query_documents(
        drive_query,
        None,
        false,
        transaction,
        Some(platform_version.protocol_version),
    )?;

    let fee = documents_outcome.cost();
    let fee_result = FeeResult {
        storage_fee: 0,
        processing_fee: fee,
        fee_refunds: Default::default(),
        removed_bytes_from_system: 0,
        lifetime_storage_fees: Default::default(),
        archive_fee: 0,
    };
    let mut documents = documents_outcome.documents_owned();

    if documents.is_empty() {
        Ok((None, fee_result))
    } else {
        Ok((Some(documents.remove(0)), fee_result))
    }
}

/// PROTOCOL_VERSION_12+ implementation. Passes `Some(epoch)` to
/// `query_documents` for the real grovedb cost; bills it via
/// `execution_context.add_operation`. Document returned is
/// epoch-independent — same as v0.
#[allow(clippy::too_many_arguments)]
fn fetch_document_with_id_v1(
    drive: &Drive,
    contract: &DataContract,
    document_type: DocumentTypeRef,
    id: Identifier,
    epoch: &Epoch,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<Option<Document>, Error> {
    let drive_query = DriveDocumentQuery {
        contract,
        document_type,
        internal_clauses: InternalClauses {
            primary_key_in_clause: None,
            primary_key_equal_clause: Some(WhereClause {
                field: "$id".to_string(),
                operator: WhereOperator::Equal,
                value: Value::Identifier(id.to_buffer()),
            }),
            in_clauses: Vec::new(),
            range_clause: None,
            equal_clauses: Default::default(),
        },
        offset: None,
        limit: Some(1),
        order_by: Default::default(),
        start_at: None,
        start_at_included: false,
        block_time_ms: None,
        resolved_time_ranges: vec![],
        sub_queries: vec![],
    };

    // Diff vs `_v0`: epoch is `Some(...)` and the cost is billed via
    // add_operation on the outer execution_context.
    let documents_outcome = drive.query_documents(
        drive_query,
        Some(epoch),
        false,
        transaction,
        Some(platform_version.protocol_version),
    )?;
    execution_context.add_operation(ValidationOperation::PrecalculatedOperation(FeeResult {
        storage_fee: 0,
        processing_fee: documents_outcome.cost(),
        fee_refunds: Default::default(),
        removed_bytes_from_system: 0,
        lifetime_storage_fees: Default::default(),
        archive_fee: 0,
    }));

    let mut documents = documents_outcome.documents_owned();

    if documents.is_empty() {
        Ok(None)
    } else {
        Ok(Some(documents.remove(0)))
    }
}

// ============================================================================
// fetch_document_with_id_and_storage_flags
// ============================================================================

/// `fetch_document_with_id` for a caller that also needs the storage flags of the document's
/// stored element, which name who holds its storage: the same query by `$id`, read through
/// `query_documents_with_flags` and billed the same way.
///
/// Called by a moderator's field change (protocol version 15), which is written in the name of
/// whoever holds the document, and by the batch transformer of protocol version 16 for the
/// replaced documents of a type with permissions, which a grantee writes in the owner's name.
/// It reads what `fetch_document_with_id` reads, so it has one generation.
#[allow(clippy::too_many_arguments)]
pub(crate) fn fetch_document_with_id_and_storage_flags(
    drive: &Drive,
    contract: &DataContract,
    document_type: DocumentTypeRef,
    id: Identifier,
    epoch: &Epoch,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<Option<(Document, Option<StorageFlags>)>, Error> {
    let drive_query = DriveDocumentQuery {
        contract,
        document_type,
        internal_clauses: InternalClauses {
            primary_key_in_clause: None,
            primary_key_equal_clause: Some(WhereClause {
                field: "$id".to_string(),
                operator: WhereOperator::Equal,
                value: Value::Identifier(id.to_buffer()),
            }),
            in_clauses: Vec::new(),
            range_clause: None,
            equal_clauses: Default::default(),
        },
        offset: None,
        limit: Some(1),
        order_by: Default::default(),
        start_at: None,
        start_at_included: false,
        block_time_ms: None,
        resolved_time_ranges: vec![],
        sub_queries: vec![],
    };

    let documents_outcome = drive.query_documents_with_flags(
        drive_query,
        Some(epoch),
        false,
        transaction,
        Some(platform_version.protocol_version),
    )?;
    execution_context.add_operation(ValidationOperation::PrecalculatedOperation(FeeResult {
        storage_fee: 0,
        processing_fee: documents_outcome.cost(),
        fee_refunds: Default::default(),
        removed_bytes_from_system: 0,
        lifetime_storage_fees: Default::default(),
        archive_fee: 0,
    }));

    Ok(documents_outcome.documents_owned().into_iter().next())
}

// ============================================================================
// fetch_document_through_lookup
// ============================================================================

/// A computed lookup key's hash, billed: only [`hash_lookup_key`] builds one,
/// after adding the hash to the execution context, so a key is never hashed
/// unbilled or billed twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BilledLookupKey([u8; 32]);

impl BilledLookupKey {
    /// The hash, the value of the index property the key fills.
    pub(crate) fn digest(&self) -> [u8; 32] {
        self.0
    }
}

/// Hashes `key` for a create by `writer_id` of a document of
/// `declaring_document_type` carrying `document_data`, `"."` reading
/// `reference_id` (an element's, the writer's or the creator's id; `None` for a
/// property carrying the reference, which the key names by its path),
/// `"$ownerId"` the writer and `"$actorId"` `actor_id`, the identity signing the
/// transition, and bills it as the double SHA-256 it is
/// (`ValidationOperation::DoubleSha256`, by the blocks it hashes). `None`, with
/// nothing hashed or billed, when the preimage cannot be assembled. A key the
/// caller cannot evaluate, one reading the actor without one handed, is an
/// internal error ([`LookupHashKey::ensure_evaluable`]), not a key that finds
/// nothing.
pub(crate) fn hash_lookup_key(
    key: &LookupHashKey,
    declaring_document_type: DocumentTypeRef,
    reference_id: Option<Identifier>,
    writer_id: Identifier,
    actor_id: Option<Identifier>,
    document_data: &BTreeMap<String, Value>,
    execution_context: &mut StateTransitionExecutionContext,
) -> Result<Option<BilledLookupKey>, Error> {
    key.ensure_evaluable(actor_id).map_err(Error::Protocol)?;
    let Ok((digest, blocks)) = key.key_value(
        declaring_document_type,
        reference_id,
        writer_id,
        actor_id,
        document_data,
    ) else {
        return Ok(None);
    };
    execution_context.add_operation(ValidationOperation::DoubleSha256(blocks));
    Ok(Some(BilledLookupKey(digest)))
}

/// The document a `refersTo` lookup resolves to for one value: the one the
/// declared unique index of `document_type` finds for the key assembled from
/// `reference_value` (the identifier property's value, one array element, the
/// writer or the creator, or the value of a string or byte array property
/// carrying the reference), the writer `owner_id`, the actor `actor_id` (the
/// identity signing the transition, `None` for a generation not handed it) and
/// the sources in `document_data`, a document of `declaring_document_type`. `None` when no
/// document matches (the document the index finds must hold each string or
/// byte array part of the key exactly, see [`holds_key_part`]), when a key part
/// is one no index entry can hold, found without a read (a string or byte
/// array read as is, longer than an index key may be: the referring property
/// need not share the referenced one's bounds), and when the key cannot be
/// assembled or the index is missing or not unique. Contract registration and
/// update refuse the last
/// three (an optional source, a missing or non-unique index), and a referenced
/// type's indexes cannot change on update, so for a validated contract they
/// cannot happen; if one did, the write is refused rather than judged against
/// a partial key.
///
/// The query is billed exactly as [`fetch_document_with_id`] v1 bills an id
/// fetch: an equality query over the index's properties (the shape the unique
/// index conflict check builds), limit 1, whose processing cost is added to
/// `execution_context`. A computed key is `billed_key` when the caller hashed
/// it already, and is otherwise hashed and billed here, by [`hash_lookup_key`].
/// Only reached from the document reference validation, which exists from
/// protocol version 14, so it carries no version of its own.
#[allow(clippy::too_many_arguments)]
pub(crate) fn fetch_document_through_lookup(
    drive: &Drive,
    contract: &DataContract,
    document_type: DocumentTypeRef,
    declaring_document_type: DocumentTypeRef,
    lookup: &DocumentReferenceLookup,
    reference_value: &Value,
    document_data: &BTreeMap<String, Value>,
    owner_id: Identifier,
    actor_id: Option<Identifier>,
    billed_key: Option<BilledLookupKey>,
    epoch: &Epoch,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<Option<Document>, Error> {
    // Registration resolved the index its `findBy` names, and a type's indexes
    // never change, so this only guards a declaration no registration admits:
    // one naming no unique index finds no document
    if lookup.resolve_index(document_type).is_err() {
        return Ok(None);
    }
    // A function's `"."` param reads an identifier (an element, the writer or
    // the creator); a property carrying the reference is named by its path.
    // The writer is passed in place, inert before protocol version 14: only
    // meta-schema v3 admits a computed key, and the `"$ownerId"` param that
    // reads the writer
    let reference_id = match reference_value {
        Value::Identifier(id) => Some(Identifier::from(*id)),
        _ => None,
    };
    let billed_key = match (billed_key, lookup.hash_key()) {
        (Some(billed_key), _) => Some(billed_key),
        (None, Some((_, key))) => hash_lookup_key(
            key,
            declaring_document_type,
            reference_id,
            owner_id,
            actor_id,
            document_data,
            execution_context,
        )?,
        (None, None) => None,
    };
    let computed_key = billed_key.map(|key| Value::Bytes32(key.digest()));
    let Some(key_values) = lookup
        .key_values(
            reference_value,
            document_data,
            owner_id,
            actor_id,
            computed_key.as_ref(),
        )
        .map_err(Error::Protocol)?
    else {
        return Ok(None);
    };
    // A key part no index entry can hold finds no document. Serializing it is
    // what the query does first, and its failure is the value's, not the state's
    if key_values.iter().any(|(index_property, value)| {
        document_type
            .serialize_value_for_key(index_property, value, platform_version)
            .is_err()
    }) {
        return Ok(None);
    }
    let equal_clauses = key_values
        .iter()
        .map(|(field, value)| {
            (
                field.clone(),
                WhereClause {
                    field: field.clone(),
                    operator: WhereOperator::Equal,
                    value: value.clone(),
                },
            )
        })
        .collect();

    let drive_query = DriveDocumentQuery {
        contract,
        document_type,
        internal_clauses: InternalClauses {
            primary_key_in_clause: None,
            primary_key_equal_clause: None,
            in_clauses: Vec::new(),
            range_clause: None,
            equal_clauses,
        },
        offset: None,
        // The index is unique and every one of its properties is fixed, so at
        // most one document matches
        limit: Some(1),
        order_by: Default::default(),
        start_at: None,
        start_at_included: false,
        block_time_ms: None,
        resolved_time_ranges: vec![],
        sub_queries: vec![],
    };

    let documents_outcome = drive.query_documents(
        drive_query,
        Some(epoch),
        false,
        transaction,
        Some(platform_version.protocol_version),
    )?;
    execution_context.add_operation(ValidationOperation::PrecalculatedOperation(FeeResult {
        storage_fee: 0,
        processing_fee: documents_outcome.cost(),
        fee_refunds: Default::default(),
        removed_bytes_from_system: 0,
        lifetime_storage_fees: Default::default(),
        archive_fee: 0,
    }));

    Ok(documents_outcome
        .documents_owned()
        .into_iter()
        .next()
        .filter(|document| {
            key_values.iter().all(|(index_property, value)| {
                holds_key_part(document_type, document, index_property, value)
            })
        }))
}

/// Whether `document`, found through an index of `document_type` under a key
/// whose part for `index_property` is `value`, holds that value. The index
/// finds a document by the key's encoding, which reads two values one way for
/// a string and a byte array: the empty string as `"\0"`, and an empty byte
/// array as no value at all. So for those the document must hold exactly the
/// same text or bytes, whichever binary form either side carries; every other
/// kind encodes one value one way only, and holds by being found. A `chooseFirst`
/// reads it for the 32-byte hashes it compares, which it judges byte for byte.
pub(crate) fn holds_key_part(
    document_type: DocumentTypeRef,
    document: &Document,
    index_property: &str,
    value: &Value,
) -> bool {
    let held = document.get(index_property);
    match document_type
        .flattened_properties()
        .get(index_property)
        .map(|property| &property.property_type)
    {
        Some(DocumentPropertyType::String(_)) => matches!(
            (held.and_then(Value::as_text), value.as_text()),
            (Some(held), Some(value)) if held == value
        ),
        Some(DocumentPropertyType::ByteArray(_)) => matches!(
            (held.map(Value::as_bytes_slice), value.as_bytes_slice()),
            (Some(Ok(held)), Ok(value)) if held == value
        ),
        _ => true,
    }
}

// ============================================================================
// fetch_documents_holding_in_order
// ============================================================================

/// The documents of `document_type` holding `value` at `property`, read in `order` (each
/// entry a property and whether it ascends; within equal values the index keeps them by id,
/// in the direction of the last) through the type's index over exactly `property` and the
/// ordered properties, which registration demands, bounded by `range` on the first ordered
/// property, at most `limit`: the commitments a `refersTo` `chooseFirst` reads. Expired
/// documents the cleanup has not reached yet are among them, as the index still holds them.
///
/// Returns the documents and the query's processing cost, which the caller bills within the
/// scan's budget. Only reached from the document reference validation, which exists from
/// protocol version 14, so it carries no version of its own.
#[allow(clippy::too_many_arguments)]
pub(crate) fn fetch_documents_holding_in_order(
    drive: &Drive,
    contract: &DataContract,
    document_type: DocumentTypeRef,
    property: &str,
    value: Value,
    order: &[(String, bool)],
    range: Option<WhereClause>,
    limit: u16,
    epoch: &Epoch,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<(Vec<Document>, FeeResult), Error> {
    let drive_query = DriveDocumentQuery {
        contract,
        document_type,
        internal_clauses: InternalClauses {
            primary_key_in_clause: None,
            primary_key_equal_clause: None,
            in_clauses: Vec::new(),
            range_clause: range,
            equal_clauses: BTreeMap::from([(
                property.to_string(),
                WhereClause {
                    field: property.to_string(),
                    operator: WhereOperator::Equal,
                    value,
                },
            )]),
        },
        offset: None,
        limit: Some(limit),
        order_by: order
            .iter()
            .map(|(field, ascending)| {
                (
                    field.clone(),
                    OrderClause {
                        field: field.clone(),
                        ascending: *ascending,
                    },
                )
            })
            .collect(),
        start_at: None,
        start_at_included: false,
        block_time_ms: None,
        resolved_time_ranges: vec![],
        sub_queries: vec![],
    };

    let documents_outcome = drive.query_documents(
        drive_query,
        Some(epoch),
        false,
        transaction,
        Some(platform_version.protocol_version),
    )?;
    let cost = FeeResult::new_from_processing_fee(documents_outcome.cost());

    Ok((documents_outcome.documents_owned(), cost))
}

// ============================================================================
// has_contested_document_with_document_id — unchanged
// ============================================================================

pub(crate) fn has_contested_document_with_document_id<'a>(
    drive: &Drive,
    contract: &'a DataContract,
    document_type: DocumentTypeRef<'a>,
    document_id: Identifier,
    epoch: Option<&Epoch>,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<(bool, FeeResult), Error> {
    let drive_query = DriveContestedDocumentQuery {
        contract,
        document_type,
        internal_clauses: PrimaryContestedInternalClauses {
            primary_key_in_clause: None,
            primary_key_equal_clause: Some(document_id),
        },
    };

    let documents_outcome = drive.query_contested_documents(
        drive_query,
        epoch,
        false,
        transaction,
        Some(platform_version.protocol_version),
    )?;

    let fee = documents_outcome.cost();
    let fee_result = FeeResult {
        storage_fee: 0,
        processing_fee: fee,
        fee_refunds: Default::default(),
        removed_bytes_from_system: 0,
        lifetime_storage_fees: Default::default(),
        archive_fee: 0,
    };
    let documents = documents_outcome.documents_owned();

    if documents.is_empty() {
        Ok((false, fee_result))
    } else {
        Ok((true, fee_result))
    }
}
