//! Post-quantum `P2pqkh` platform addresses a wallet owns.

pub mod book;
pub mod derivation;
pub mod discovery;
mod registered_signer;
pub(crate) mod scan;
pub mod signer;
mod wallet;
#[cfg(test)]
mod wallet_tests;

pub use book::{
    P2pqkhAddressBook, P2pqkhAddressEntry, P2pqkhAddressRecord, P2pqkhBalance, P2PQKH_GAP_LIMIT,
};
pub use derivation::{
    derive_p2pqkh_address_from_seed, derive_p2pqkh_address_key_from_seed,
    seed_derives_platform_payment_account, DerivedP2pqkhAddressKey, P2pqkhAddressBranch,
    P2pqkhAddressHash, P2pqkhAddressSlot, DEFAULT_P2PQKH_KEY_TYPE, P2PQKH_KEY_CLASS,
};
pub use discovery::{
    P2pqkhDiscovery, P2pqkhDiscoveryEnd, P2pqkhDiscoveryStop, P2pqkhSeedResolver,
    P2PQKH_DISCOVERY_PASS_LIMIT,
};
pub(crate) use discovery::{P2pqkhDiscoveryControl, P2pqkhDiscoveryEnds, P2pqkhDiscoveryPass};
pub use signer::{P2pqkhSeedSigner, WithP2pqkhSigner};
pub(crate) use wallet::p2pqkh_addresses_since;
