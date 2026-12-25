//! Inert stand-in for [`ShieldedChangeSet`] used when the `shielded`
//! feature is off.
//!
//! [`ShieldedChangeSet`]: crate::changeset::ShieldedChangeSet

use crate::changeset::merge::Merge;

/// Shielded delta that can never carry data — the `shielded` feature is off.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ShieldedChangeSet;

impl ShieldedChangeSet {
    /// Always `true`; this stand-in has nowhere to hold a delta.
    pub fn is_empty(&self) -> bool {
        true
    }
}

impl Merge for ShieldedChangeSet {
    fn merge(&mut self, _other: Self) {}

    fn is_empty(&self) -> bool {
        true
    }
}
