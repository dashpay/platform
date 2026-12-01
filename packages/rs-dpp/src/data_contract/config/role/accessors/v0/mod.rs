use crate::data_contract::document_type::permissions::RoleTarget;

/// Getters for a role of format 0.
pub trait ContractRoleV0Getters {
    /// What the role's leaves find, and how.
    fn target(&self) -> &RoleTarget;
}
