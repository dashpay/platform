//! Post-quantum `P2pqkh` platform addresses a wallet owns.
//!
//! - [`derivation`]: how a key and its address are derived from the wallet's seed.
//! - [`book`]: the addresses a wallet holds and what Platform is proven to hold for each.
//! - [`signer`]: signing a spend from one with a key derived from the seed.
//! - [`sync`]: one sync pass over these and the wallet's `P2pkh` addresses.
//! - `wallet`: what [`PlatformAddressWallet`](super::PlatformAddressWallet) offers of them.

pub mod book;
pub mod derivation;
pub mod signer;
pub(crate) mod sync;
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
pub use signer::{P2pqkhSeedSigner, WithP2pqkhSigner};
