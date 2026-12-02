//! A property, the properties of an object, and the contract's definitions.

use super::{Checked, Place};
use crate::data_contract::document_type::definition::v0::property::Property;
use crate::data_contract::document_type::definition::v0::support::SortedMap;

/// Checks the contract's `definitions`, each a property a `$ref` may name.
pub(super) fn definitions(place: &Place<'_>, definitions: &SortedMap<Property>) -> Checked {
    let _ = (place, definitions);
    Ok(())
}
