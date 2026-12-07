#[cfg(feature = "state-transitions")]
pub mod identity_key_signer;
#[cfg(feature = "state-transitions")]
pub mod p2pqkh_address_key_signer;
#[cfg(feature = "state-transitions")]
pub mod signer;

pub mod private_key_text;
pub mod single_key_signer;

#[cfg(feature = "state-transitions")]
pub use identity_key_signer::IdentityKeySigner;
#[cfg(feature = "state-transitions")]
pub use p2pqkh_address_key_signer::P2pqkhAddressKeySigner;
pub use private_key_text::{private_key_from_text, PrivateKeyTextError};
pub use single_key_signer::SingleKeySigner;
