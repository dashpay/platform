//! Generation 2 checks required members of existing objects. The same restrictions on
//! moderator changes and immutable fields apply here to new top-level requirements.

use crate::data_contract::document_type::accessors::{
    DocumentTypeV0Getters, DocumentTypeV2Getters,
};
use crate::data_contract::document_type::property::{property_at_path, top_level_property};
use crate::data_contract::document_type::DocumentTypeRef;
use std::collections::BTreeSet;

impl DocumentTypeRef<'_> {
    /// Returns the first reason a new requirement would prevent a moderator change or
    /// a replace. As for object members, every immutable listing counts, even a condition
    /// that would allow the first write.
    pub(super) fn blocked_required_property(&self, new: DocumentTypeRef) -> Option<String> {
        let moderators_change_fields = !new.moderator_changeable_fields().is_empty();
        let immutable = new.immutable_fields();
        let conditional = new.immutable_field_conditions();
        if !moderators_change_fields && immutable.is_empty() && conditional.is_empty() {
            return None;
        }
        let frozen = |name: &str| immutable.contains(name) || conditional.contains_key(name);
        let old = self.properties();
        let old_flat = self.flattened_properties();
        let old_required = self.required_fields();
        let required = new.required_fields();
        // A stored document may hold an existing object, so a replace may have to add
        // a required member to it. Inside a new object the member is needed only when
        // every new object enclosing it is itself required.
        let required_on_replace = |mut path: &str| {
            while required.contains(path) {
                let Some((parent, _)) = path.rsplit_once('.') else {
                    return true;
                };
                if property_at_path(old, parent).is_some() {
                    return true;
                }
                path = parent;
            }
            false
        };
        // Two outputs can share an optional input. Requiring either forces both,
        // regardless of their declaration order.
        let required_params: BTreeSet<_> = new
            .generated_from_fields()
            .iter()
            .filter(|(path, _)| !old_flat.contains_key(path) && required_on_replace(path))
            .flat_map(|(_, generated)| generated.property_params())
            .collect();
        for (name, property) in new.properties() {
            if old.contains_key(name) {
                continue;
            }
            // Older types could already require a name without declaring the property.
            if property.required && moderators_change_fields && !old_required.contains(name) {
                return Some(format!(
                    "new required field '{name}' can not be added to a type whose moderators change \
                     fields of its documents. A moderator's change checks the whole document again \
                     but cannot add '{name}' to an older document. Add it as optional"
                ));
            }
            let generated_on_replace = || {
                property.generated_from.as_ref().is_some_and(|generated| {
                    generated
                        .property_params()
                        .any(|param| required_on_replace(param) || required_params.contains(param))
                })
            };
            if frozen(name) && (property.required || generated_on_replace()) {
                return Some(format!(
                    "new field '{name}' cannot be immutable because a replace of an older \
                     document must set it. Add it without immutable, then list it in a later \
                     update with \"when\": {{ \"present\": \"$old.{name}\" }} to allow the first write"
                ));
            }
            if !property.required {
                continue;
            }
            // A generated value must be absent when a param is absent. Even an optional
            // member used as a new param must therefore be added on replace.
            let Some(generated) = &property.generated_from else {
                continue;
            };
            for param in generated.property_params() {
                let field = top_level_property(param);
                if old_flat.contains_key(param) || !frozen(field) {
                    continue;
                }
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
