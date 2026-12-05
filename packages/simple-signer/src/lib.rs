#[cfg(feature = "state-transitions")]
pub mod identity_private_keys;
#[cfg(feature = "state-transitions")]
pub mod signer;

pub mod private_key_text;
pub mod single_key_signer;

#[cfg(feature = "state-transitions")]
pub use identity_private_keys::IdentityPrivateKeys;
pub use private_key_text::{private_key_from_text, PrivateKeyTextError};
pub use single_key_signer::SingleKeySigner;
