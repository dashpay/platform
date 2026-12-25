//! Generation 1 of a document type's stored form: generation 0 and, after it, the type's
//! parsed permissions ([`DocumentPermissions`]). The rules are stored in a form of their own,
//! so that a change to the in-memory types never changes stored bytes; the roles they name are
//! stored as generation 0 stores a type's reference targets. A type without permissions stores
//! `None` there, one byte more than generation 0.
//!
//! This module is frozen once released: a change to what is stored, or to how it is read back,
//! is a new generation.

use crate::data_contract::document_type::class_methods::shared_validation::SharedValidation;
use crate::data_contract::document_type::permissions::{
    DocumentAction, DocumentPermissions, DocumentTypePermissionsGetters, PermissionFields,
    PermissionRule, PermissionSubject, RoleTarget,
};
use crate::data_contract::document_type::serialized_version::v0::rules::StoredRule;
use crate::data_contract::document_type::serialized_version::v0::DocumentTypeInSerializationFormatV0;
use crate::data_contract::document_type::{
    ContractSchemaDefinitions, DocumentType, DocumentTypeRef,
};
use crate::ProtocolError;
use bincode::enc::write::SizeWriter;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization::PLATFORM_BINCODE_CONFIG;
use platform_value::{Identifier, Value};
use platform_version::version::PlatformVersion;
use std::collections::{BTreeMap, BTreeSet};

/// A document type compiled, generation 1.
#[derive(Debug, Clone, PartialEq, Encode, Decode, DecodeUntrusted)]
pub struct DocumentTypeInSerializationFormatV1 {
    /// Everything generation 0 stores, in its bytes.
    base: DocumentTypeInSerializationFormatV0,
    /// The type's permissions, `None` for a type that declares none.
    permissions: Option<StoredPermissions>,
}

/// [`DocumentPermissions`].
#[derive(Debug, Clone, PartialEq, Encode, Decode, DecodeUntrusted)]
struct StoredPermissions {
    rules: BTreeMap<String, StoredPermissionRule>,
    roles: BTreeMap<String, RoleTarget>,
}

/// [`PermissionRule`].
#[derive(Debug, Clone, PartialEq, Encode, Decode, DecodeUntrusted)]
struct StoredPermissionRule {
    subjects: Vec<StoredSubject>,
    /// In the order of [`StoredAction`], no two alike.
    actions: Vec<StoredAction>,
    fields: Option<StoredFields>,
    when: Option<StoredRule>,
}

/// [`PermissionSubject`].
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
enum StoredSubject {
    ContractOwner,
    Owner,
    Creator,
    Authenticated,
    Role(String),
}

/// [`DocumentAction`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Encode, Decode, DecodeUntrusted)]
enum StoredAction {
    Create,
    Replace,
    Delete,
    Erase,
    Transfer,
    UpdatePrice,
    Purchase,
}

/// [`PermissionFields`].
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
enum StoredFields {
    All,
    Named(BTreeSet<String>),
}

impl From<&PermissionSubject> for StoredSubject {
    fn from(subject: &PermissionSubject) -> Self {
        match subject {
            PermissionSubject::ContractOwner => StoredSubject::ContractOwner,
            PermissionSubject::Owner => StoredSubject::Owner,
            PermissionSubject::Creator => StoredSubject::Creator,
            PermissionSubject::Authenticated => StoredSubject::Authenticated,
            PermissionSubject::Role(role) => StoredSubject::Role(role.clone()),
        }
    }
}

impl From<StoredSubject> for PermissionSubject {
    fn from(subject: StoredSubject) -> Self {
        match subject {
            StoredSubject::ContractOwner => PermissionSubject::ContractOwner,
            StoredSubject::Owner => PermissionSubject::Owner,
            StoredSubject::Creator => PermissionSubject::Creator,
            StoredSubject::Authenticated => PermissionSubject::Authenticated,
            StoredSubject::Role(role) => PermissionSubject::Role(role),
        }
    }
}

impl From<DocumentAction> for StoredAction {
    fn from(action: DocumentAction) -> Self {
        match action {
            DocumentAction::Create => StoredAction::Create,
            DocumentAction::Replace => StoredAction::Replace,
            DocumentAction::Delete => StoredAction::Delete,
            DocumentAction::Erase => StoredAction::Erase,
            DocumentAction::Transfer => StoredAction::Transfer,
            DocumentAction::UpdatePrice => StoredAction::UpdatePrice,
            DocumentAction::Purchase => StoredAction::Purchase,
        }
    }
}

impl From<StoredAction> for DocumentAction {
    fn from(action: StoredAction) -> Self {
        match action {
            StoredAction::Create => DocumentAction::Create,
            StoredAction::Replace => DocumentAction::Replace,
            StoredAction::Delete => DocumentAction::Delete,
            StoredAction::Erase => DocumentAction::Erase,
            StoredAction::Transfer => DocumentAction::Transfer,
            StoredAction::UpdatePrice => DocumentAction::UpdatePrice,
            StoredAction::Purchase => DocumentAction::Purchase,
        }
    }
}

impl From<&PermissionFields> for StoredFields {
    fn from(fields: &PermissionFields) -> Self {
        match fields {
            PermissionFields::All => StoredFields::All,
            PermissionFields::Named(fields) => StoredFields::Named(fields.clone()),
        }
    }
}

impl From<StoredFields> for PermissionFields {
    fn from(fields: StoredFields) -> Self {
        match fields {
            StoredFields::All => PermissionFields::All,
            StoredFields::Named(fields) => PermissionFields::Named(fields),
        }
    }
}

impl From<&DocumentPermissions> for StoredPermissions {
    fn from(permissions: &DocumentPermissions) -> Self {
        StoredPermissions {
            rules: permissions
                .rules
                .iter()
                .map(|(name, rule)| {
                    let stored = StoredPermissionRule {
                        subjects: rule.subjects.iter().map(StoredSubject::from).collect(),
                        actions: rule
                            .actions
                            .iter()
                            .copied()
                            .map(StoredAction::from)
                            .collect(),
                        fields: rule.fields.as_ref().map(StoredFields::from),
                        when: rule.when.as_ref().map(StoredRule::from),
                    };
                    (name.clone(), stored)
                })
                .collect(),
            roles: permissions.roles.clone(),
        }
    }
}

impl TryFrom<StoredPermissions> for DocumentPermissions {
    type Error = ProtocolError;

    fn try_from(permissions: StoredPermissions) -> Result<Self, ProtocolError> {
        let rules = permissions
            .rules
            .into_iter()
            .map(|(name, rule)| {
                let action_count = rule.actions.len();
                let actions: BTreeSet<DocumentAction> =
                    rule.actions.into_iter().map(DocumentAction::from).collect();
                if actions.len() != action_count {
                    return Err(ProtocolError::CorruptedSerialization(format!(
                        "stored document type: permission rule \"{name}\" lists an action twice"
                    )));
                }
                let rule = PermissionRule {
                    subjects: rule
                        .subjects
                        .into_iter()
                        .map(PermissionSubject::from)
                        .collect(),
                    actions,
                    fields: rule.fields.map(PermissionFields::from),
                    when: rule.when.map(Into::into),
                };
                Ok((name, rule))
            })
            .collect::<Result<_, ProtocolError>>()?;
        Ok(DocumentPermissions {
            rules,
            roles: permissions.roles,
        })
    }
}

impl DocumentTypeInSerializationFormatV1 {
    /// This compiled type with each name of an integer type in what its documents are
    /// checked against read as `integer`, as generation 0 reads them.
    #[cfg(feature = "validation")]
    pub(super) fn with_integer_type_names_as_integer(mut self) -> Result<Self, ProtocolError> {
        self.base = self.base.with_integer_type_names_as_integer()?;
        Ok(self)
    }

    /// `document_type`, of a contract whose `$defs` are `contract_definitions`, compiled:
    /// generation 0's form, with the type's permissions beside it.
    pub(super) fn try_from_document_type(
        document_type: DocumentTypeRef,
        contract_definitions: ContractSchemaDefinitions,
        shared: Option<&mut SharedValidation<'_>>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        Ok(DocumentTypeInSerializationFormatV1 {
            base: DocumentTypeInSerializationFormatV0::try_from_document_type(
                document_type,
                contract_definitions,
                shared,
                platform_version,
            )?,
            permissions: document_type.permissions().map(StoredPermissions::from),
        })
    }

    /// A lower bound of the bytes `document_type` compiles to in this generation: generation
    /// 0's, whose form this generation writes first, and the bytes the roles its permissions
    /// name encode to, measured from the type's own roles. A shared role is declared once in
    /// the contract's config and stored in every document type naming it, so what those copies
    /// hold is what a bound on a build has to count. The rest of the permissions, the option
    /// holding them and their rules, is counted as nothing, so the floor stays a lower bound:
    /// the roles are written as the last field of the permissions, in these bytes.
    pub(super) fn compiled_size_floor(
        document_type: DocumentTypeRef,
    ) -> Result<u64, ProtocolError> {
        let floor = DocumentTypeInSerializationFormatV0::compiled_size_floor(document_type)?;
        let Some(permissions) = document_type.permissions() else {
            return Ok(floor);
        };
        let mut size = SizeWriter::default();
        bincode::encode_into_writer(&permissions.roles, &mut size, PLATFORM_BINCODE_CONFIG)
            .map_err(|error| {
                ProtocolError::PlatformSerializationError(format!(
                    "unable to measure the roles a document type names: {error}"
                ))
            })?;
        Ok(floor.saturating_add(size.bytes_written as u64))
    }

    /// Whether this stored form is what `document_type`, of a contract whose `$defs` are
    /// `contract_definitions`, compiles to at `platform_version`, its permissions included.
    pub(super) fn is_compiled_from(
        &self,
        document_type: DocumentTypeRef,
        contract_definitions: ContractSchemaDefinitions,
        platform_version: &PlatformVersion,
    ) -> Result<bool, ProtocolError> {
        if self.permissions != document_type.permissions().map(StoredPermissions::from) {
            return Ok(false);
        }
        self.base.is_compiled_from_ignoring_permissions(
            document_type,
            contract_definitions,
            platform_version,
        )
    }

    /// The document type `name` of the contract `data_contract_id` read back, with `schema`, the
    /// schema it was compiled from: generation 0's reading, and the stored permissions.
    pub(super) fn into_document_type(
        self,
        name: &str,
        data_contract_id: Identifier,
        schema: Value,
    ) -> Result<DocumentType, ProtocolError> {
        let DocumentType::V2(mut document_type) =
            self.base
                .into_document_type(name, data_contract_id, schema)?
        else {
            return Err(ProtocolError::CorruptedCodeExecution(
                "generation 0 of the compiled document type reads back a document type V2"
                    .to_string(),
            ));
        };
        document_type.permissions = self
            .permissions
            .map(DocumentPermissions::try_from)
            .transpose()?;
        Ok(DocumentType::V2(document_type))
    }
}

#[cfg(test)]
mod tests;
