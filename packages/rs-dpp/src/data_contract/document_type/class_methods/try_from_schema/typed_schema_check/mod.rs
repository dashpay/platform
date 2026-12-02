//! The check of a document type's typed definition at registration (protocol version 16),
//! which full validation runs on a definition where it runs
//! [`check_document_type_schema`](super::native_schema) on a schema.
//!
//! A definition has the shape of the grammar already: a keyword the grammar does not have, a
//! value of another kind than its keyword takes, and a name outside a closed set of names
//! cannot be held by one. What is left for registration to refuse is what the grammar leaves
//! free: the text of a name or of a path, the range of a number, the length of a list, two
//! entries of a list that must differ, and one keyword declared without another it needs.
//! Each rule here is one the schema check makes of the schema the definition writes back to,
//! so a definition is refused exactly when that schema is: the tests beside this module check
//! every case both ways.
//!
//! A definition breaking a rule is refused with an [`InvalidDocumentTypeDefinitionError`],
//! which says where in the definition the rule is broken, by the keywords an author writes.

use crate::consensus::basic::data_contract::InvalidDocumentTypeDefinitionError;
use crate::consensus::ConsensusError;
use crate::data_contract::document_type::definition::v0::property::Property;
use crate::data_contract::document_type::definition::v0::support::SortedMap;
use crate::data_contract::document_type::definition::DocumentTypeDefinitionV0;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

mod document_type;
mod indexes;
mod properties;
mod references;
mod rules;
#[cfg(test)]
mod tests;

type Checked = Result<(), ProtocolError>;

/// Checks `definition`, the definition of the document type `name`, and the contract's
/// `definitions` its properties may refer to, against the rules of registration.
pub(super) fn check_document_type_definition(
    name: &str,
    definition: &DocumentTypeDefinitionV0,
    definitions: Option<&SortedMap<Property>>,
    platform_version: &PlatformVersion,
) -> Checked {
    let root = Place::root(name, platform_version);
    document_type::check(&root, definition)?;
    if let Some(definitions) = definitions {
        root.at("$defs", |place| properties::definitions(place, definitions))?;
    }
    Ok(())
}

/// A check of one value of a definition, knowing where the value is.
struct Place<'a> {
    /// The check of the value holding this one, and this value's keyword, name or index in
    /// it.
    parent: Option<(&'a Place<'a>, String)>,
    /// The name of the document type the definition is of.
    document_type_name: &'a str,
    platform_version: &'a PlatformVersion,
}

impl<'a> Place<'a> {
    /// The check of a definition of the document type `document_type_name`, at its root.
    fn root(document_type_name: &'a str, platform_version: &'a PlatformVersion) -> Self {
        Self {
            parent: None,
            document_type_name,
            platform_version,
        }
    }

    /// Runs `check` on the member `segment` of the value in hand: a keyword, the name of a
    /// property or of a rule, or the index of an entry of a list.
    fn at<T>(
        &self,
        segment: impl ToString,
        check: impl FnOnce(&Place<'_>) -> Result<T, ProtocolError>,
    ) -> Result<T, ProtocolError> {
        check(&Place {
            parent: Some((self, segment.to_string())),
            document_type_name: self.document_type_name,
            platform_version: self.platform_version,
        })
    }

    /// Where the value in hand is: the keywords, names and indexes down to it, joined by
    /// dots. Empty at the definition's root.
    fn path(&self) -> String {
        match &self.parent {
            None => String::new(),
            Some((parent, segment)) => {
                let parent = parent.path();
                if parent.is_empty() {
                    segment.clone()
                } else {
                    format!("{parent}.{segment}")
                }
            }
        }
    }

    /// The refusal of the value in hand, which breaks the rule `message` states.
    fn fail(&self, message: impl Into<String>) -> ProtocolError {
        ProtocolError::ConsensusError(Box::new(ConsensusError::from(
            InvalidDocumentTypeDefinitionError::new(
                self.document_type_name.to_string(),
                self.path(),
                message.into(),
            ),
        )))
    }
}
