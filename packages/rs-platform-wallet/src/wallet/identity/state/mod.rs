//! In-memory identity state + per-identity mutations.

pub mod managed_identity;
pub mod manager;

pub use managed_identity::{
    BlockTime, DashPayState, KeyExchangeBook, ManagedIdentity, PrivateContact, StoredKeyExchange,
};
pub use manager::IdentityLocation;
pub use manager::IdentityManager;
pub use manager::RegistrationIndex;
