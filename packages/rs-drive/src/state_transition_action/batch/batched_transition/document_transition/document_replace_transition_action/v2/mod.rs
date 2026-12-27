//! Generation 2 of the replace-action → `Document` conversion (protocol version 16): generation
//! 1, and the document records as `$editorId` the identity writing it when that is not its
//! owner, which the action carries. On a document type with permissions another identity may
//! replace a document in its owner's name; an owner's replace, and every replace on another
//! type, records none, so the stored editor is never carried into a revision it did not write.

use dpp::document::{Document, DocumentV0Setters};
use dpp::platform_value::Identifier;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;

use super::{DocumentFromReplaceTransitionActionV1, DocumentReplaceTransitionActionV0};

/// document from replace transition v2
pub trait DocumentFromReplaceTransitionActionV2 {
    /// Attempts to create a new `Document` from the given `DocumentReplaceTransitionAction`
    /// reference and `owner_id`, as generation 1 does, recording the action's editor.
    fn try_from_replace_transition_action_v2(
        value: &DocumentReplaceTransitionActionV0,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError>
    where
        Self: Sized;
    /// Attempts to create a new `Document` from the given `DocumentReplaceTransitionAction`
    /// instance and `owner_id`, as generation 1 does, recording the action's editor.
    fn try_from_owned_replace_transition_action_v2(
        value: DocumentReplaceTransitionActionV0,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError>
    where
        Self: Sized;
}

impl DocumentFromReplaceTransitionActionV2 for Document {
    fn try_from_replace_transition_action_v2(
        value: &DocumentReplaceTransitionActionV0,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let mut document =
            Self::try_from_replace_transition_action_v1(value, owner_id, platform_version)?;
        document.set_editor_id(value.editor_id);
        Ok(document)
    }

    fn try_from_owned_replace_transition_action_v2(
        value: DocumentReplaceTransitionActionV0,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let editor_id = value.editor_id;
        let mut document =
            Self::try_from_owned_replace_transition_action_v1(value, owner_id, platform_version)?;
        document.set_editor_id(editor_id);
        Ok(document)
    }
}
