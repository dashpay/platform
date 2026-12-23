//! Generation 2 checks required members of existing objects. The same restrictions on
//! moderator changes and immutable fields apply here to new top-level requirements.

use crate::data_contract::document_type::accessors::{
    DocumentTypeV0Getters, DocumentTypeV2Getters,
};
use crate::data_contract::document_type::property::top_level_property;
use crate::data_contract::document_type::DocumentTypeRef;

impl DocumentTypeRef<'_> {
    /// A conditional freeze counts too. The update cannot tell which stored documents
    /// meet the condition, and a replace must work for those documents too.
    pub(super) fn blocked_required_property(&self, new: DocumentTypeRef) -> Option<String> {
        let moderators_change_fields = !new.moderator_changeable_fields().is_empty();
        let immutable = new.immutable_fields();
        let conditional = new.immutable_field_conditions();
        if !moderators_change_fields && immutable.is_empty() && conditional.is_empty() {
            return None;
        }
        let frozen = |name: &str| immutable.contains(name) || conditional.contains_key(name);
        for (name, property) in new.properties() {
            if !property.required || self.properties().contains_key(name) {
                continue;
            }
            if moderators_change_fields {
                return Some(format!(
                    "new required field '{name}' can not be added to a type whose moderators change \
                     fields of its documents. A moderator's change checks the whole document again \
                     but cannot add '{name}' to an older document. Add it as optional"
                ));
            }
            if frozen(name) {
                return Some(format!(
                    "new required field '{name}' can not be added as immutable. A replace of an \
                     older document must set it. Add it as optional"
                ));
            }
            // A generated value must be absent when a param is absent. Even an optional
            // member used as a new param must therefore be added on replace.
            let Some(generated) = &property.generated_from else {
                continue;
            };
            if let Some(param) = generated.property_params().find(|param| {
                !self.flattened_properties().contains_key(*param)
                    && frozen(top_level_property(param))
            }) {
                let field = top_level_property(param);
                return Some(format!(
                    "new required field '{name}' can not be added. Generating it on replace \
                     requires setting '{param}', which changes the immutable property \
                     '{field}'. Add '{name}' as optional"
                ));
            }
        }
        None
    }
}
