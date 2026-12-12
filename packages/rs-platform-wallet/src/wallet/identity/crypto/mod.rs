//! Pure cryptographic helpers used across the identity domain.
//!
//! No state, no network — just deterministic functions over keys,
//! paths, and bytes.

pub mod auto_accept;
pub mod contact_info;
pub mod dip14;
pub mod key_derivation;
pub mod private_key_match;
pub mod provider;
pub mod validation;

pub use auto_accept::derive_auto_accept_private_key;
pub use contact_info::{
    decode_private_data, derive_contact_info_keys, encode_private_data, ContactInfoKeys,
    ContactInfoPrivateData,
};
pub use dash_sdk::platform::dashpay::{
    encode_invitation_uri, parse_invitation_uri, voucher_credit_output, voucher_output_index,
    wif_network_matches, InviterInfo, ParsedInvitation,
};
pub use dip14::{
    calculate_account_reference, derive_contact_payment_address, derive_contact_payment_addresses,
    derive_contact_xpub, unmask_account_reference, ContactXpubData, DEFAULT_CONTACT_GAP_LIMIT,
};
pub(crate) use key_derivation::takes_a_derivation_breadcrumb;
pub use key_derivation::{
    identity_key_derivation, signs_with_derived_identity_key, IdentityKeyDerivation,
};
pub(crate) use private_key_match::identity_key_with_data;
pub use private_key_match::{identity_private_key_match, IdentityPrivateKeyMatch};
pub use provider::{ContactCryptoProvider, ContactInfoOpened, ContactInfoSealed};
#[allow(deprecated)]
pub use validation::pubkey_binds_expected_key_data;
