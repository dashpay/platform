//! Identity domain — every aspect of how this wallet owns
//! identities on Platform, including the DashPay contract state
//! layered on top of each identity.

pub mod crypto;
pub mod network;
pub mod state;
pub mod types;

#[allow(deprecated)]
pub use crypto::pubkey_binds_expected_key_data;
pub use crypto::{
    calculate_account_reference, contact_code_kind, contact_code_username,
    derive_auto_accept_private_key, derive_contact_payment_address,
    derive_contact_payment_addresses, derive_contact_xpub, unmask_account_reference,
    ContactCodeKind, ContactXpubData, DEFAULT_CONTACT_GAP_LIMIT,
};
pub use network::{
    DashPayView, ExternalAccountRegistration, IdentityWallet, RegisterExternalError,
};
pub(crate) use state::BookIncarnation;
pub use state::{
    BlockTime, DashPayState, ExchangeWriter, IdentityLocation, IdentityManager, KeyExchangeBook,
    KeyExchangeDocumentsRestore, ManagedIdentity, PrivateContact, PrivateContactRequestV2Contents,
    RegistrationIndex, StoredKeyExchange, StoredPrivateContactRequestV2, WrappedKeyExchangeSecret,
    WRAPPED_KEY_EXCHANGE_SECRET_LEN,
};
pub use types::dashpay::profile::{calculate_avatar_hash, calculate_dhash_fingerprint};
pub use types::{
    normalize_persisted_profile, ContactProfileEntry, ContactRequest, DashPayProfile,
    DashpayAddressMatch, DpnsFetch, DpnsNameInfo, EstablishedContact, IdentityStatus, KeyStorage,
    PaymentAddressUpdate, PaymentDirection, PaymentEntry, PaymentStatus, PrivateKeyData,
    ProfileUpdate,
};
