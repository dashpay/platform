//! The data keywords of a document type that read the writer ([`WriterRead`]).

use super::shortcuts::{writer_reference_form, WriterReferenceForm};
use crate::data_contract::document_type::accessors::{
    DocumentTypeV0Getters, DocumentTypeV2Getters,
};
use crate::data_contract::document_type::{
    names_the_writer, DistinctFrom, DocumentPropertyReferenceTarget, DocumentTypeRef,
    EncryptedForRecipient, KeyReferenceIdentityProperty, LookupKeyParam, LookupKeySource,
    PropertyReference, ReferenceHolder, WhereCondition, WhereContainsBound, WhereNotEqualBound,
};
use platform_value::Identifier;

/// A data keyword that reads the writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum WriterReadKeyword {
    /// An `ownerRefersTo` in commitment form: it finds a commitment of the writer's own.
    OwnerRefersTo,
    /// A `creatorRefersTo` in commitment form: it finds a commitment of the creator's own, who
    /// on a create is the writer.
    CreatorRefersTo,
    /// A property's `refersTo` reading `$ownerId` or `$actorId`: as a `findBy` source or a
    /// param of a function, as the value of a `where` equality, or as a `notEqual` or
    /// `contains` bound; or a contract reference requiring whose the contract is
    /// (`contractRequirements.owner`).
    RefersTo,
    /// A property's `refersTo` that consumes the document it finds, which is the writer's own
    /// (its `where` entry `"$ownerId": "$ownerId"`).
    Consume,
    /// A key id property whose `identityPublicKey` reference names the key of `$ownerId` or
    /// `$creatorId` (`identityProperty`).
    IdentityProperty,
    /// A property whose value must differ from `$ownerId` (`distinctFrom`).
    DistinctFrom,
    /// A property encrypted to `$ownerId` (`encryptedFor.recipient`).
    EncryptedForRecipient,
    /// A `propertyConstraints` rule comparing `$ownerId` or `$actorId`, or reading a total
    /// that depends on the owner.
    PropertyConstraints,
}

impl WriterReadKeyword {
    /// The keyword as the schema spells it.
    pub fn wire_name(self) -> &'static str {
        match self {
            WriterReadKeyword::OwnerRefersTo => "ownerRefersTo",
            WriterReadKeyword::CreatorRefersTo => "creatorRefersTo",
            WriterReadKeyword::RefersTo => "refersTo",
            WriterReadKeyword::Consume => "consume",
            WriterReadKeyword::IdentityProperty => "identityProperty",
            WriterReadKeyword::DistinctFrom => "distinctFrom",
            WriterReadKeyword::EncryptedForRecipient => "encryptedFor.recipient",
            WriterReadKeyword::PropertyConstraints => "propertyConstraints",
        }
    }
}

/// A data keyword of a document type that reads the writer, which on a create is the document's
/// owner and the identity signing. It binds every write it judges, whoever the rules let write:
/// it can narrow creation, never widen it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriterRead {
    /// The keyword.
    pub keyword: WriterReadKeyword,
    /// Where it is declared: the dotted path of the property, `$ownerId` or `$creatorId` for
    /// a writer or creator reference, or the name of a `propertyConstraints` rule.
    pub path: String,
}

/// The data keywords of `document_type`, a type of the contract `data_contract_id`, that read
/// the writer: its writer or creator reference in commitment form, then each property's
/// reference, `distinctFrom` and `encryptedFor` in schema order, then its `propertyConstraints`
/// in name order. A reference that consumes is listed as `consume` alone: it reads the writer
/// through its `where` entry `"$ownerId": "$ownerId"`.
pub(super) fn writer_reads(
    data_contract_id: Identifier,
    document_type: DocumentTypeRef,
) -> Vec<WriterRead> {
    let mut reads = Vec::new();
    let mut read = |keyword: WriterReadKeyword, path: &str| {
        reads.push(WriterRead {
            keyword,
            path: path.to_string(),
        })
    };
    for (holder, reference) in document_type.reference_declarations() {
        match holder {
            ReferenceHolder::Owner | ReferenceHolder::Creator => {
                let Some(target) = reference.target() else {
                    continue;
                };
                if writer_reference_form(target, data_contract_id)
                    == WriterReferenceForm::Commitment
                {
                    let keyword = match holder {
                        ReferenceHolder::Owner => WriterReadKeyword::OwnerRefersTo,
                        _ => WriterReadKeyword::CreatorRefersTo,
                    };
                    read(keyword, holder.path());
                }
            }
            ReferenceHolder::Property(path) => {
                if let PropertyReference::KeyId(key) = reference {
                    if matches!(
                        key.identity_property,
                        KeyReferenceIdentityProperty::OwnerId
                            | KeyReferenceIdentityProperty::CreatorId
                    ) {
                        read(WriterReadKeyword::IdentityProperty, path);
                    }
                    continue;
                }
                let Some(target) = reference.target() else {
                    continue;
                };
                let leaves = target.leaves_with_paths();
                if leaves.iter().any(|(_, leaf)| consumes(leaf)) {
                    read(WriterReadKeyword::Consume, path);
                } else if leaves.iter().any(|(_, leaf)| reads_the_writer(leaf)) {
                    read(WriterReadKeyword::RefersTo, path);
                }
            }
        }
    }
    for (path, property) in document_type.flattened_properties() {
        if matches!(property.distinct_from, Some(DistinctFrom::OwnerId)) {
            read(WriterReadKeyword::DistinctFrom, path);
        }
        if property
            .encrypted_for
            .as_ref()
            .is_some_and(|encrypted_for| encrypted_for.recipient == EncryptedForRecipient::Owner)
        {
            read(WriterReadKeyword::EncryptedForRecipient, path);
        }
    }
    for (name, rule) in document_type.property_constraints() {
        if rule.reads_owner() || rule.reads_actor() {
            read(WriterReadKeyword::PropertyConstraints, name);
        }
    }
    reads
}

/// Whether the reference leaf `leaf` consumes the document it finds.
fn consumes(leaf: &DocumentPropertyReferenceTarget) -> bool {
    leaf.as_any_document_reference()
        .and_then(|declaration| declaration.lookup)
        .is_some_and(|lookup| lookup.consume)
}

/// Whether the reference leaf `leaf` reads the writer, `$ownerId` or `$actorId`: as a `findBy`
/// source or a param of a function (of the key or of `chooseFirst`), as the referring side of
/// a `where` equality, or as the bound of a `notEqual` or a `contains`; or, on a contract
/// target, through an `owner` requirement, which compares the referenced contract's owner with
/// the document's.
fn reads_the_writer(leaf: &DocumentPropertyReferenceTarget) -> bool {
    if let DocumentPropertyReferenceTarget::Contract {
        contract_requirements,
    } = leaf
    {
        return contract_requirements.owner.is_some();
    }
    let Some(declaration) = leaf.as_any_document_reference() else {
        return false;
    };
    let writer_param =
        |param: &LookupKeyParam| matches!(param, LookupKeyParam::Writer | LookupKeyParam::Actor);
    let in_where = declaration
        .property_agreement
        .keys()
        .any(|referring| names_the_writer(referring))
        || declaration.where_conditions.values().any(|condition| {
            matches!(
                condition,
                WhereCondition::NotEqual(WhereNotEqualBound::Writer | WhereNotEqualBound::Actor)
                    | WhereCondition::Contains(
                        WhereContainsBound::Writer | WhereContainsBound::Actor
                    )
            )
        });
    let in_lookup = declaration.lookup.is_some_and(|lookup| {
        lookup.keys.values().any(|source| match source {
            LookupKeySource::Hash(key) => key.params.iter().any(writer_param),
            source => source.is_writer(),
        }) || lookup
            .choose_first
            .as_ref()
            .is_some_and(|choose_first| choose_first.valid_when.params.iter().any(writer_param))
    });
    in_where || in_lookup
}
