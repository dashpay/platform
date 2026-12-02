use crate::data_contract::document_type::definition::v0::reference::Reference;

/// Getters for a role of format 0.
pub trait ContractRoleV0Getters {
    /// The role as its author declares it.
    fn declaration(&self) -> &Reference;
}
