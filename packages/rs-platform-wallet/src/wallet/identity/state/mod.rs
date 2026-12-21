//! In-memory identity state + per-identity mutations.

pub mod key_disable;
pub mod managed_identity;
pub mod manager;

pub use key_disable::{check_keys_can_be_disabled, KeyDisableRefusal, LastEnabledKeyError};
pub(crate) use managed_identity::BookIncarnation;
pub use managed_identity::{
    BlockTime, DashPayState, ExchangeWriter, KeyExchangeBook, KeyExchangeDocumentsRestore,
    ManagedIdentity, PrivateContact, PrivateContactRequestV2Contents, StoredKeyExchange,
    StoredPrivateContactRequestV2, WrappedKeyExchangeSecret, WRAPPED_KEY_EXCHANGE_SECRET_LEN,
};
pub use manager::IdentityLocation;
pub use manager::IdentityManager;
pub use manager::RegistrationIndex;
