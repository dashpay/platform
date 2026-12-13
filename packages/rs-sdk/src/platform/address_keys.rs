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

/// The platform payment account a `P2pqkh` address is derived in when the caller names none:
/// the wallet's first.
pub const DEFAULT_P2PQKH_ACCOUNT: u32 = 0;

/// The most `P2pqkh` addresses one call derives ([`derive_p2pqkh_address_keys`]). Each costs a
/// post-quantum key generation, which runs on the caller's thread (a browser's, for the
/// JavaScript SDK); a caller that wants more pages with the start index.
pub const MAX_P2PQKH_ADDRESSES_PER_CALL: u32 = 100;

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

/// The path dpp derives the key of the `P2pqkh` address at `index` at, or
/// [`Error::InvalidRequest`] when it derives none there: a key type an address may not use or
/// the tree does not derive, an account, key class or index of 2^31 or more.
fn address_key_path(
    network: Network,
    account: u32,
    key_class: u32,
    key_type: KeyType,
    index: u32,
) -> Result<String, Error> {
    hardened_platform_address_key_path(network, account, key_class, key_type, index)
        .map(|path| path.path().to_string())
        .map_err(|error| match error {
            ProtocolError::Generic(message) => Error::InvalidRequest(message),
            other => Error::InvalidRequest(other.to_string()),
        })
}

/// Derives from a wallet's 64 byte BIP39 seed the key of the `P2pqkh` address of `key_type`
/// ([`DEFAULT_P2PQKH_KEY_TYPE`] when `None`) at `index` of platform payment account `account`
/// ([`DEFAULT_P2PQKH_ACCOUNT`] when `None`), in the key class [`P2PQKH_KEY_CLASS`]: its
/// private key, the public key the address is the hash of, and its path. A key type an address
/// may not use or the tree does not derive, and an account or index of 2^31 or more, are
/// refused as [`Error::InvalidRequest`].
pub fn derive_p2pqkh_address_key(
    seed: &[u8; 64],
    network: Network,
    account: Option<u32>,
    key_type: Option<KeyType>,
    index: u32,
) -> Result<DerivedP2pqkhAddressKey, Error> {
    derive_p2pqkh_address_key_in_class(
        seed,
        network,
        account.unwrap_or(DEFAULT_P2PQKH_ACCOUNT),
        P2PQKH_KEY_CLASS,
        key_type.unwrap_or(DEFAULT_P2PQKH_KEY_TYPE),
        index,
    )
}

/// [`derive_p2pqkh_address_key`] in a key class the caller names, for a wallet that holds an
/// address recorded in a class other than [`P2PQKH_KEY_CLASS`] and must spend from it. New
/// addresses are derived in [`P2PQKH_KEY_CLASS`]: an address of another class is found by no
/// client that was not told of it.
pub fn derive_p2pqkh_address_key_in_class(
    seed: &[u8; 64],
    network: Network,
    account: u32,
    key_class: u32,
    key_type: KeyType,
    index: u32,
) -> Result<DerivedP2pqkhAddressKey, Error> {
    let path = address_key_path(network, account, key_class, key_type, index)?;
    let private_key = derive_hardened_platform_address_private_key(
        seed, network, account, key_class, key_type, index,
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
/// `account`, from address index `start_index` (0 when `None`) on, in index order
/// ([`derive_p2pqkh_address_key`], with its defaults). More than
/// [`MAX_P2PQKH_ADDRESSES_PER_CALL`] addresses, and a run whose last index the tree cannot
/// derive at, are refused as [`Error::InvalidRequest`] before any key is derived.
pub fn derive_p2pqkh_address_keys(
    seed: &[u8; 64],
    network: Network,
    account: Option<u32>,
    key_type: Option<KeyType>,
    start_index: Option<u32>,
    count: u32,
) -> Result<Vec<DerivedP2pqkhAddressKey>, Error> {
    if count > MAX_P2PQKH_ADDRESSES_PER_CALL {
        return Err(Error::InvalidRequest(format!(
            "one call derives at most {MAX_P2PQKH_ADDRESSES_PER_CALL} addresses, not {count}; \
             derive more with a later start index"
        )));
    }
    let start_index = start_index.unwrap_or(0);
    let Some(last) = count.checked_sub(1) else {
        return Ok(Vec::new());
    };
    let last = start_index.checked_add(last).ok_or_else(|| {
        Error::InvalidRequest(format!(
            "address indices from {start_index}, {count} of them, do not fit in 32 bits"
        ))
    })?;
    // The whole run is derivable, or nothing is derived.
    address_key_path(
        network,
        account.unwrap_or(DEFAULT_P2PQKH_ACCOUNT),
        P2PQKH_KEY_CLASS,
        key_type.unwrap_or(DEFAULT_P2PQKH_KEY_TYPE),
        last,
    )?;
    (start_index..=last)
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
            let key = derive_p2pqkh_address_key(&seed(), network, None, None, 0).expect("derives");
            assert_eq!(key.path, path);
            let address = key.address();
            assert_eq!(hex::encode(address.hash()), hash, "{network:?}");
            assert_eq!(address.to_bech32m_string(network), string, "{network:?}");
        }
    }

    /// The default derivation is the one in [`P2PQKH_KEY_CLASS`], and another key class is
    /// another branch of the path, with other addresses.
    #[test]
    fn should_derive_in_the_key_class_the_caller_names() {
        let default =
            derive_p2pqkh_address_key(&seed(), Network::Testnet, None, None, 0).expect("derives");
        let named = |key_class: u32| {
            derive_p2pqkh_address_key_in_class(
                &seed(),
                Network::Testnet,
                DEFAULT_P2PQKH_ACCOUNT,
                key_class,
                DEFAULT_P2PQKH_KEY_TYPE,
                0,
            )
        };
        let same = named(P2PQKH_KEY_CLASS).expect("derives");
        assert_eq!(same.path, default.path);
        assert_eq!(same.address(), default.address());
        let other = named(P2PQKH_KEY_CLASS + 1).expect("derives");
        assert_eq!(other.path, "m/9'/1'/17'/0'/1'/5'/0'");
        assert_ne!(other.address(), default.address());
        assert!(matches!(named(1 << 31), Err(Error::InvalidRequest(_))));
    }

    #[test]
    fn should_derive_a_run_of_addresses_in_index_order() {
        let keys = derive_p2pqkh_address_keys(&seed(), Network::Testnet, None, None, Some(2), 3)
            .expect("derives");
        assert_eq!(keys.len(), 3);
        for (key, index) in keys.iter().zip(2..) {
            let alone = derive_p2pqkh_address_key(
                &seed(),
                Network::Testnet,
                Some(0),
                Some(KeyType::ML_DSA_65),
                index,
            )
            .expect("derives");
            assert_eq!(key.address(), alone.address());
            assert_eq!(key.path, alone.path);
        }
        assert!(
            derive_p2pqkh_address_keys(&seed(), Network::Testnet, None, None, None, 0)
                .expect("an empty run")
                .is_empty()
        );
    }

    /// A run too long, or one reaching an index the tree cannot derive at, is refused before
    /// any key is derived.
    #[test]
    fn should_refuse_a_run_it_cannot_derive_whole() {
        for (start, count) in [
            (None, MAX_P2PQKH_ADDRESSES_PER_CALL + 1),
            (Some((1 << 31) - 1), 2),
            (Some(u32::MAX), 2),
        ] {
            assert!(
                matches!(
                    derive_p2pqkh_address_keys(&seed(), Network::Testnet, None, None, start, count),
                    Err(Error::InvalidRequest(_))
                ),
                "{start:?} {count}"
            );
        }
    }

    #[test]
    fn should_refuse_a_key_type_an_address_may_not_use() {
        assert!(matches!(
            derive_p2pqkh_address_key(
                &seed(),
                Network::Testnet,
                None,
                Some(KeyType::ECDSA_SECP256K1),
                0
            ),
            Err(Error::InvalidRequest(_))
        ));
    }
}
