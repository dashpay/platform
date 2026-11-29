//! A shared role of a contract (`config.roles`), as a document type naming it reads it.
//!
//! A role is a leaf, or an `anyOf` or `allOf` of roles. A leaf is either in the grammar a
//! document type's `ownerRefersTo` takes ([`RoleTarget::Lookup`]: a document found by `findBy`
//! through a unique index, or the element of a list, `inList`), or the by-id form roles alone
//! take ([`RoleTarget::ById`]: a document found by the id a property of the acted-on document
//! holds).
//!
//! **The writer of a role is the actor.** A role's `where` names the acting identity as
//! `"$actorId"`. It is stored in the slot the shipped grammar keeps for the writer: `"$ownerId"`
//! on the referring side of an equality, and the `Writer` bounds of `notEqual` and `contains`.
//! Inside a role nothing else can fill that slot, since `"$ownerId"` and `"$creatorId"` are
//! refused as values there, so the slot always reads the identity signing the transition, never
//! the acted-on document's owner.

use crate::data_contract::document_type::property::{
    DocumentPropertyReferenceTarget, ReferenceCombinator, WhereCondition,
};
use crate::document::property_names::OWNER_ID;
use bincode::de::{BorrowDecoder, BorrowUntrustedDecoder, Decoder, UntrustedDecoder};
use bincode::error::DecodeError;
use bincode::{BorrowDecode, BorrowDecodeUntrusted, Decode, DecodeUntrusted, Encode};
use platform_value::Identifier;
use std::cell::Cell;
use std::collections::BTreeMap;

/// The deepest a role's `anyOf` and `allOf` may nest in its stored form. Registration holds a
/// role to `max_reference_expression_depth`, far below it; this bounds the decoder of bytes
/// read back from state, whatever a limit becomes.
pub const MAX_ROLE_EXPRESSION_DECODE_DEPTH: usize = 16;

/// A shared role, or one operand of a role's `anyOf` or `allOf`.
// Consensus-encoded in the compiled document type form 1: variants are appended, never inserted.
// @append_only
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
pub enum RoleTarget {
    /// A leaf in the grammar `ownerRefersTo` takes: a `permanentDocument` or
    /// `deletableDocument` found by `findBy`, or a `permanentDocument` with `inList`. Never an
    /// expression: a role's expressions are [`RoleTarget::AnyOf`] and [`RoleTarget::AllOf`].
    Lookup(DocumentPropertyReferenceTarget),
    /// `anyOf`: the actor holds at least one operand.
    AnyOf(RoleOperands),
    /// `allOf`: the actor holds every operand.
    AllOf(RoleOperands),
    /// Roles only: the document found by the id a property of the acted-on document holds.
    ById(RoleDocumentById),
}

/// The kind of document a by-id role leaf finds.
// Consensus-encoded in the compiled document type form 1: variants are appended, never inserted.
// @append_only
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
pub enum RoleDocumentKind {
    /// `permanentDocument`: its documents never leave state.
    Permanent,
    /// `deletableDocument`: its documents may leave state.
    Deletable,
}

/// A by-id role leaf: `findBy` exactly `{ "$id": "<id_property>" }`, with no `"."` and no
/// `inList`. Its `where` names the actor by exactly one equality valued `"$actorId"`, kept in
/// `property_agreement` under `"$ownerId"` (see the module documentation).
// Consensus-encoded in the compiled document type form 1: fields are appended, never inserted.
// @append_only
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
pub struct RoleDocumentById {
    /// What the found type must promise about its documents leaving state.
    pub kind: RoleDocumentKind,
    /// The contract the found type lives in; `None` means the declaring contract.
    pub contract_id: Option<Identifier>,
    /// The found document type.
    pub document_type_name: String,
    /// The property of the acted-on document holding the found document's id.
    pub id_property: String,
    /// The `where` equalities, `{ referring value: referenced property }`.
    pub property_agreement: BTreeMap<String, String>,
    /// The other `where` entries, by referenced property.
    pub where_conditions: BTreeMap<String, WhereCondition>,
}

/// The operands of a role's `anyOf` or `allOf`: two or more. Its decoder refuses lists nested
/// deeper than [`MAX_ROLE_EXPRESSION_DECODE_DEPTH`].
#[derive(Debug, Clone, PartialEq, Eq, Encode)]
pub struct RoleOperands(Vec<RoleTarget>);

impl RoleOperands {
    /// Wraps operands the role parser has checked.
    pub fn new(operands: Vec<RoleTarget>) -> Self {
        Self(operands)
    }

    /// The operands, in declared order.
    pub fn operands(&self) -> &[RoleTarget] {
        &self.0
    }
}

std::thread_local! {
    /// How many role operand lists this thread is decoding inside one another.
    static ROLE_OPERAND_LIST_DECODE_DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// Runs `decode`, the decoding of one operand list, one level deeper than the list around it,
/// refusing it past [`MAX_ROLE_EXPRESSION_DECODE_DEPTH`].
fn decode_operands(
    decode: impl FnOnce() -> Result<Vec<RoleTarget>, DecodeError>,
) -> Result<RoleOperands, DecodeError> {
    struct LeaveList;

    impl Drop for LeaveList {
        fn drop(&mut self) {
            ROLE_OPERAND_LIST_DECODE_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
        }
    }

    let depth = ROLE_OPERAND_LIST_DECODE_DEPTH.with(|depth| depth.get()) + 1;
    if depth > MAX_ROLE_EXPRESSION_DECODE_DEPTH {
        return Err(DecodeError::OtherString(format!(
            "role expression nesting depth {depth} exceeds the maximum of \
             {MAX_ROLE_EXPRESSION_DECODE_DEPTH}"
        )));
    }
    ROLE_OPERAND_LIST_DECODE_DEPTH.with(|current| current.set(depth));
    let _leave = LeaveList;
    decode().map(RoleOperands)
}

impl<Context> Decode<Context> for RoleOperands {
    fn decode<D: Decoder<Context = Context>>(decoder: &mut D) -> Result<Self, DecodeError> {
        decode_operands(|| Vec::decode(decoder))
    }
}

impl<'de, Context> BorrowDecode<'de, Context> for RoleOperands {
    fn borrow_decode<D: BorrowDecoder<'de, Context = Context>>(
        decoder: &mut D,
    ) -> Result<Self, DecodeError> {
        decode_operands(|| Vec::borrow_decode(decoder))
    }
}

impl<Context> DecodeUntrusted<Context> for RoleOperands {
    fn decode_untrusted<D: UntrustedDecoder<Context = Context>>(
        decoder: &mut D,
    ) -> Result<Self, DecodeError> {
        decode_operands(|| Vec::decode_untrusted(decoder))
    }
}

impl<'de, Context> BorrowDecodeUntrusted<'de, Context> for RoleOperands {
    fn borrow_decode_untrusted<D: BorrowUntrustedDecoder<'de, Context = Context>>(
        decoder: &mut D,
    ) -> Result<Self, DecodeError> {
        decode_operands(|| Vec::borrow_decode_untrusted(decoder))
    }
}

/// One leaf of a role.
#[derive(Debug, Clone, Copy)]
pub enum RoleLeaf<'a> {
    /// A leaf in the grammar `ownerRefersTo` takes.
    Lookup(&'a DocumentPropertyReferenceTarget),
    /// A by-id leaf.
    ById(&'a RoleDocumentById),
}

impl<'a> RoleLeaf<'a> {
    /// The contract the leaf finds its document in, as declared: `None` for the declaring one.
    pub fn contract_id(self) -> Option<Identifier> {
        match self {
            RoleLeaf::Lookup(target) => target
                .as_list_element_reference()
                .map(|list| list.contract_id)
                .or_else(|| {
                    target
                        .as_any_document_reference()
                        .map(|declaration| declaration.contract_id)
                })
                .flatten(),
            RoleLeaf::ById(leaf) => leaf.contract_id,
        }
    }

    /// Whether the leaf finds its document in the contract `contract_id`: it names no contract,
    /// or names that one.
    pub fn is_in_contract(self, contract_id: Identifier) -> bool {
        self.contract_id().is_none_or(|named| named == contract_id)
    }

    /// The document type the leaf finds its document in.
    pub fn document_type_name(self) -> &'a str {
        match self {
            RoleLeaf::Lookup(target) => {
                if let Some(list) = target.as_list_element_reference() {
                    return &list.document_type_name;
                }
                target
                    .as_any_document_reference()
                    .map(|declaration| declaration.document_type_name)
                    .unwrap_or_default()
            }
            RoleLeaf::ById(leaf) => &leaf.document_type_name,
        }
    }

    /// The `where` equalities of the leaf, `{ referring value: referenced property }`.
    pub fn property_agreement(self) -> Option<&'a BTreeMap<String, String>> {
        match self {
            RoleLeaf::Lookup(target) => target
                .as_list_element_reference()
                .map(|list| &list.property_agreement)
                .or_else(|| {
                    target
                        .as_any_document_reference()
                        .map(|declaration| declaration.property_agreement)
                }),
            RoleLeaf::ById(leaf) => Some(&leaf.property_agreement),
        }
    }

    /// The other `where` entries of the leaf, by referenced property.
    pub fn where_conditions(self) -> Option<&'a BTreeMap<String, WhereCondition>> {
        match self {
            RoleLeaf::Lookup(target) => target
                .as_list_element_reference()
                .map(|list| &list.where_conditions)
                .or_else(|| {
                    target
                        .as_any_document_reference()
                        .map(|declaration| declaration.where_conditions)
                }),
            RoleLeaf::ById(leaf) => Some(&leaf.where_conditions),
        }
    }

    /// Whether the leaf's `where` names the actor by an equality (`{ key: "$actorId" }`).
    pub fn names_the_actor_by_equality(self) -> bool {
        self.property_agreement()
            .is_some_and(|pairs| pairs.contains_key(OWNER_ID))
    }

    /// The properties the leaf reads of the document it finds: its `findBy` keys, the
    /// referenced side of its `where` entries and, for an `inList`, the list.
    pub fn source_reads(self) -> Vec<&'a str> {
        let mut reads = Vec::new();
        match self {
            RoleLeaf::Lookup(target) => {
                if let Some(list) = target.as_list_element_reference() {
                    reads.push(list.in_list.as_str());
                } else if let Some(lookup) = target
                    .as_any_document_reference()
                    .and_then(|declaration| declaration.lookup)
                {
                    reads.extend(lookup.keys.keys().map(String::as_str));
                }
            }
            RoleLeaf::ById(_) => {}
        }
        if let Some(pairs) = self.property_agreement() {
            reads.extend(pairs.values().map(String::as_str));
        }
        if let Some(conditions) = self.where_conditions() {
            reads.extend(conditions.keys().map(String::as_str));
        }
        reads
    }
}

impl RoleTarget {
    /// The combinator and operands of an expression, `None` for a leaf.
    pub fn combinator(&self) -> Option<(ReferenceCombinator, &RoleOperands)> {
        match self {
            RoleTarget::AnyOf(operands) => Some((ReferenceCombinator::AnyOf, operands)),
            RoleTarget::AllOf(operands) => Some((ReferenceCombinator::AllOf, operands)),
            RoleTarget::Lookup(_) | RoleTarget::ById(_) => None,
        }
    }

    /// Every leaf, with where it sits (`anyOf[1].allOf[0]`; empty for a role that is a leaf).
    pub fn leaves_with_paths(&self) -> Vec<(String, RoleLeaf<'_>)> {
        fn walk<'a>(
            target: &'a RoleTarget,
            path: String,
            leaves: &mut Vec<(String, RoleLeaf<'a>)>,
        ) {
            match target {
                RoleTarget::Lookup(leaf) => leaves.push((path, RoleLeaf::Lookup(leaf))),
                RoleTarget::ById(leaf) => leaves.push((path, RoleLeaf::ById(leaf))),
                RoleTarget::AnyOf(operands) | RoleTarget::AllOf(operands) => {
                    let name = target
                        .combinator()
                        .map(|(combinator, _)| combinator.wire_name())
                        .unwrap_or_default();
                    let separator = if path.is_empty() { "" } else { "." };
                    for (index, operand) in operands.operands().iter().enumerate() {
                        walk(operand, format!("{path}{separator}{name}[{index}]"), leaves);
                    }
                }
            }
        }
        let mut leaves = Vec::new();
        walk(self, String::new(), &mut leaves);
        leaves
    }

    /// The role with every leaf naming `contract_id` rewritten to omit it, which means the same:
    /// two spellings of one leaf compare equal.
    pub fn with_own_contract_id_omitted(&self, contract_id: Identifier) -> RoleTarget {
        let omitted = |named: &mut Option<Identifier>| {
            if *named == Some(contract_id) {
                *named = None;
            }
        };
        match self {
            RoleTarget::Lookup(leaf) => {
                let mut leaf = leaf.clone();
                match &mut leaf {
                    DocumentPropertyReferenceTarget::PermanentDocument { contract_id, .. }
                    | DocumentPropertyReferenceTarget::PermanentDocumentLookup {
                        contract_id,
                        ..
                    }
                    | DocumentPropertyReferenceTarget::DeletableDocument { contract_id, .. }
                    | DocumentPropertyReferenceTarget::DeletableDocumentLookup {
                        contract_id,
                        ..
                    }
                    | DocumentPropertyReferenceTarget::ModeratedDocument { contract_id, .. } => {
                        omitted(contract_id)
                    }
                    DocumentPropertyReferenceTarget::ListElement(list) => {
                        omitted(&mut list.contract_id)
                    }
                    _ => {}
                }
                RoleTarget::Lookup(leaf)
            }
            RoleTarget::ById(leaf) => {
                let mut leaf = leaf.clone();
                omitted(&mut leaf.contract_id);
                RoleTarget::ById(leaf)
            }
            RoleTarget::AnyOf(operands) => RoleTarget::AnyOf(RoleOperands::new(
                operands
                    .operands()
                    .iter()
                    .map(|operand| operand.with_own_contract_id_omitted(contract_id))
                    .collect(),
            )),
            RoleTarget::AllOf(operands) => RoleTarget::AllOf(RoleOperands::new(
                operands
                    .operands()
                    .iter()
                    .map(|operand| operand.with_own_contract_id_omitted(contract_id))
                    .collect(),
            )),
        }
    }

    /// How many leaves the role holds.
    pub fn leaf_count(&self) -> usize {
        match self {
            RoleTarget::Lookup(_) | RoleTarget::ById(_) => 1,
            RoleTarget::AnyOf(operands) | RoleTarget::AllOf(operands) => {
                operands.operands().iter().map(RoleTarget::leaf_count).sum()
            }
        }
    }

    /// How many `anyOf` and `allOf` sit on the longest path from the role to a leaf.
    pub fn expression_depth(&self) -> usize {
        match self.combinator() {
            None => 0,
            Some((_, operands)) => {
                1 + operands
                    .operands()
                    .iter()
                    .map(RoleTarget::expression_depth)
                    .max()
                    .unwrap_or(0)
            }
        }
    }

    /// Every operand list, with where it sits (`anyOf`, `anyOf[1].allOf`); none for a leaf.
    pub fn operand_lists(&self) -> Vec<(String, &[RoleTarget])> {
        fn walk<'a>(
            target: &'a RoleTarget,
            path: String,
            lists: &mut Vec<(String, &'a [RoleTarget])>,
        ) {
            let Some((combinator, operands)) = target.combinator() else {
                return;
            };
            let separator = if path.is_empty() { "" } else { "." };
            let here = format!("{path}{separator}{}", combinator.wire_name());
            lists.push((here.clone(), operands.operands()));
            for (index, operand) in operands.operands().iter().enumerate() {
                walk(operand, format!("{here}[{index}]"), lists);
            }
        }
        let mut lists = Vec::new();
        walk(self, String::new(), &mut lists);
        lists
    }
}
