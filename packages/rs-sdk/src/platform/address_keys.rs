//! The keys of a wallet's post-quantum `P2pqkh` platform addresses, derived from its BIP39 seed.
//!
//! The path and the private key are dpp's (`address_funds::hardened_derivation`, key-wallet's
//! Dash hardened tree at `m/9'/coin_type'/17'/account'/key_class'/key_type'/index'`), which
//! every wallet follows, so one mnemonic owns the same addresses in every client. Every level of
//! that path is hardened: there is no extended public key, and an address is derived from the
//! seed and from nothing less. This module decides the key class and the default key type.

use dpp::address_funds::hardened_derivation::{
    derive_hardened_platform_address_private_key, hardened_platform_address_key_path,
};
use dpp::address_funds::{AddressPublicKey, PlatformAddress};
use dpp::dashcore::Network;
use dpp::identity::KeyType;
use dpp::ProtocolError;
use zeroize::Zeroizing;

use crate::Error;

/// The key type of a `P2pqkh` address when the caller names none.
pub const DEFAULT_P2PQKH_KEY_TYPE: KeyType = KeyType::ML_DSA_65;

/// The key class `P2pqkh` addresses are derived in: DIP-17's default class, the one the Rust
/// wallet tracks its platform payment accounts in, so the addresses derived here are the ones
/// it finds and spends from.
pub const P2PQKH_KEY_CLASS: u32 = 0;

/// The key of a `P2pqkh` address, derived from a wallet's seed.
pub struct DerivedP2pqkhAddressKey {
    /// The private key, in the form dpp's witness functions take. Wiped on drop.
    pub private_key: Zeroizing<Vec<u8>>,
    /// The public key the address is the hash of.
    pub public_key: AddressPublicKey,
    /// The derivation path, `m/9'/coin_type'/17'/account'/key_class'/key_type'/index'`.
    pub path: String,
}

impl DerivedP2pqkhAddressKey {
    /// The address of the key.
    pub fn address(&self) -> PlatformAddress {
        self.public_key.address()
    }
}

impl std::fmt::Debug for DerivedP2pqkhAddressKey {
    /// Never the private key.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DerivedP2pqkhAddressKey")
            .field("address", &self.address())
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

/// Derives from a wallet's 64 byte BIP39 seed the key of the `P2pqkh` address of `key_type` at
/// `index` of platform payment account `account`, in the key class [`P2PQKH_KEY_CLASS`]: its
/// private key, the public key the address is the hash of, and its path. Refused for a key
/// type an address may not use or the tree does not derive, and for an account or index of
/// 2^31 or more.
pub fn derive_p2pqkh_address_key(
    seed: &[u8; 64],
    network: Network,
    account: u32,
    key_type: KeyType,
    index: u32,
) -> Result<DerivedP2pqkhAddressKey, Error> {
    let path =
        hardened_platform_address_key_path(network, account, P2PQKH_KEY_CLASS, key_type, index)?
            .path()
            .to_string();
    let private_key = derive_hardened_platform_address_private_key(
        seed,
        network,
        account,
        P2PQKH_KEY_CLASS,
        key_type,
        index,
    )?;
    let public_key = public_key(key_type, &private_key)?;
    Ok(DerivedP2pqkhAddressKey {
        private_key,
        public_key,
        path,
    })
}

/// The public key of `private_key`, in a frame of its own. Post-quantum key generation needs
/// large stack buffers, and the wasm32 stack is small: kept apart, they are never on the stack
/// together with a caller's own buffers (signing, among them).
#[inline(never)]
fn public_key(key_type: KeyType, private_key: &[u8]) -> Result<AddressPublicKey, ProtocolError> {
    AddressPublicKey::from_private_key(key_type, private_key)
}

/// The keys of `count` `P2pqkh` addresses of `key_type` in platform payment account
/// `account`, from address index `start_index` on, in index order
/// ([`derive_p2pqkh_address_key`]). Refused when an index would reach 2^31.
pub fn derive_p2pqkh_address_keys(
    seed: &[u8; 64],
    network: Network,
    account: u32,
    key_type: KeyType,
    start_index: u32,
    count: u32,
) -> Result<Vec<DerivedP2pqkhAddressKey>, Error> {
    let end = start_index.checked_add(count).ok_or_else(|| {
        Error::InvalidRequest(format!(
            "address indices {start_index} and {count} after it do not fit in 32 bits"
        ))
    })?;
    (start_index..end)
        .map(|index| derive_p2pqkh_address_key(seed, network, account, key_type, index))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::key_wallet::Mnemonic;

    // key-wallet's `derivation_hardened` test mnemonic
    const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon abandon abandon \
                            abandon abandon abandon about";

    fn seed() -> [u8; 64] {
        *Mnemonic::from_phrase(MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("")
    }

    /// The first ML-DSA-65 address of account 0 of the test mnemonic, as dpp and the Rust
    /// wallet pin it.
    #[test]
    fn should_derive_the_address_every_wallet_pins() {
        for (network, path, hash, string) in [
            (
                Network::Mainnet,
                "m/9'/5'/17'/0'/0'/5'/0'",
                "f88efca41aee97a4a268e61369a5d96c7f19544b54f96f562be70fac26d2a40c",
                "dash1qrugal9yrthf0f9zdrnpx6d9m9k87x25fd20jm6k90nsltpx62jqcddrycv",
            ),
            (
                Network::Testnet,
                "m/9'/1'/17'/0'/0'/5'/0'",
                "d95bdf5e780ea9607d2ca93bdeb74b348c2dd029117f45ae91e44476db446d45",
                "tdash1qrv4hh670q82jcra9j5nhh4hfv6gctws9ygh73dwj8jygakmg3k52zpkezw",
            ),
        ] {
            let key = derive_p2pqkh_address_key(&seed(), network, 0, DEFAULT_P2PQKH_KEY_TYPE, 0)
                .expect("derives");
            assert_eq!(key.path, path);
            let address = key.address();
            assert_eq!(hex::encode(address.hash()), hash, "{network:?}");
            assert_eq!(address.to_bech32m_string(network), string, "{network:?}");
        }
    }

    #[test]
    fn should_derive_a_run_of_addresses_in_index_order() {
        let keys =
            derive_p2pqkh_address_keys(&seed(), Network::Testnet, 0, KeyType::ML_DSA_65, 2, 3)
                .expect("derives");
        assert_eq!(keys.len(), 3);
        for (key, index) in keys.iter().zip(2..) {
            let alone =
                derive_p2pqkh_address_key(&seed(), Network::Testnet, 0, KeyType::ML_DSA_65, index)
                    .expect("derives");
            assert_eq!(key.address(), alone.address());
            assert_eq!(key.path, alone.path);
        }
        assert!(derive_p2pqkh_address_keys(
            &seed(),
            Network::Testnet,
            0,
            KeyType::ML_DSA_65,
            u32::MAX,
            2
        )
        .is_err());
    }

    #[test]
    fn should_refuse_a_key_type_an_address_may_not_use() {
        assert!(derive_p2pqkh_address_key(
            &seed(),
            Network::Testnet,
            0,
            KeyType::ECDSA_SECP256K1,
            0
        )
        .is_err());
    }
}
