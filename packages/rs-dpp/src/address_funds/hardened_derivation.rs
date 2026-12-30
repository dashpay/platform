//! Which keys of `P2pqkh` platform addresses key-wallet's Dash hardened tree derives, at which
//! path, and the private key it derives for them. The one rule every wallet follows, so one
//! mnemonic gives the same platform addresses in every client.
//!
//! The tree has no extended public keys: every level is hardened, so a key, and the address
//! that is its hash, is derived from the BIP39 seed and from nothing less. A wallet that shows
//! addresses without its seed keeps the addresses it derived while it had the seed.

use key_wallet::derivation_hardened;
use key_wallet::dip9::{HardenedKeyPath, HardenedKeyType};
use zeroize::Zeroizing;

use crate::address_funds::AddressPublicKey;
use crate::dashcore::Network;
use crate::identity::hardened_derivation::child_index;
use crate::identity::KeyType;
use crate::ProtocolError;

impl AddressPublicKey {
    /// The branch of the Dash hardened tree the key of a `P2pqkh` address of `key_type` is
    /// derived under: Platform's number for the key type. `None` for a key type an address may
    /// not use ([`AddressPublicKey::is_allowed_key_type`]) and for one the tree does not derive
    /// (`KeyType::hardened_tree_key_type`).
    pub fn hardened_tree_key_type(key_type: KeyType) -> Option<HardenedKeyType> {
        if Self::is_allowed_key_type(key_type) {
            key_type.hardened_tree_key_type()
        } else {
            None
        }
    }
}

/// The path in the Dash hardened tree of the key of the `P2pqkh` address of `key_type` at
/// `index` of `key_class` of `account`:
/// `m/9'/coin_type'/17'/account'/key_class'/key_type'/index'`
/// (`HardenedKeyPath::platform_payment`), the coin type being mainnet's for
/// [`Network::Mainnet`] and testnet's for every other network. Refused for a key type whose
/// address keys the tree does not derive ([`AddressPublicKey::hardened_tree_key_type`]) and
/// for an account, key class or index of 2^31 or more.
pub fn hardened_platform_address_key_path(
    network: Network,
    account: u32,
    key_class: u32,
    key_type: KeyType,
    index: u32,
) -> Result<HardenedKeyPath, ProtocolError> {
    let hardened_type = AddressPublicKey::hardened_tree_key_type(key_type).ok_or_else(|| {
        ProtocolError::Generic(format!(
            "{key_type} platform address keys are not derived in the hardened tree"
        ))
    })?;
    Ok(HardenedKeyPath::platform_payment(
        network,
        child_index(account, "account")?,
        child_index(key_class, "key class")?,
        hardened_type,
        child_index(index, "address index")?,
    ))
}

/// Derives from a wallet's 64 byte BIP39 seed the private key of the `P2pqkh` address of
/// `key_type` at `index` of `key_class` of `account`, at
/// [`hardened_platform_address_key_path`], with key-wallet's
/// `derivation_hardened::derive_private_key`. The result is the private key in the form
/// [`AddressPublicKey::from_private_key`] and the witness functions take. Wiped on drop.
pub fn derive_hardened_platform_address_private_key(
    seed: &[u8; 64],
    network: Network,
    account: u32,
    key_class: u32,
    key_type: KeyType,
    index: u32,
) -> Result<Zeroizing<Vec<u8>>, ProtocolError> {
    let path = hardened_platform_address_key_path(network, account, key_class, key_type, index)?;
    derivation_hardened::derive_private_key(seed, &path).map_err(|e| {
        ProtocolError::Generic(format!(
            "could not derive the {key_type} platform address key at account {account}, key class {key_class}, index {index}: {e}"
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address_funds::PlatformAddress;
    use crate::util::hash::hash_single;
    use key_wallet::Mnemonic;
    use strum::IntoEnumIterator;

    // key-wallet's `derivation_hardened` test mnemonic
    const MNEMONIC: &str =
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    fn seed() -> Zeroizing<[u8; 64]> {
        Mnemonic::from_phrase(MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("")
    }

    /// key-wallet's pinned vectors (`derivation_hardened::tests`): the path and private key of
    /// a platform address key of each key type an address may use, and the SHA-256 of its
    /// public key.
    #[test]
    fn should_derive_the_keys_key_wallet_pins() {
        for (network, key_type, index, path, private_key, public_key_sha256) in [
            (
                Network::Mainnet,
                KeyType::ML_DSA_65,
                0,
                "m/9'/5'/17'/0'/0'/5'/0'",
                "31af06301512b52de9c62e75c87c899c79dc4f4aad343ea791cf3220c95175b0",
                "9c96c6cd3f70b677d6b20fbb5b71890760340a43cc5571d02024f5384c41bafd",
            ),
            (
                Network::Testnet,
                KeyType::SLH_DSA_SHA2_128S,
                3,
                "m/9'/1'/17'/0'/0'/8'/3'",
                "c1aa188cfc16c77eda247512d28b5e7f4cb60d2162d47a9b1b2903ba1af19340",
                "f99758e86619e4ea836d331051a974489b821b0d3fff9550a26e5802b6dd6455",
            ),
            // "Platform address composite key": the ML-DSA-65 seed, then the P-384 scalar.
            (
                Network::Mainnet,
                KeyType::ML_DSA_65_ECDSA_P384,
                0,
                "m/9'/5'/17'/0'/0'/11'/0'",
                "e04eeeb3c2bca8ab8647c0233bae861cf8d32f2d3a910a45ce125976cfb8fb61200b6fb6baeb20b04bbb0380c32951addae6591c407ec81c7a525a6f658ccdd6b4f4260c70c4d28bc383a7b775ea0354",
                "2c95f8b2129d9bc8a3874c671edde5efa6e4d86cd7314db9cb436474e865f139",
            ),
        ] {
            let key_path = hardened_platform_address_key_path(network, 0, 0, key_type, index)
                .expect("a key type the tree derives");
            assert_eq!(key_path.path().to_string(), path, "{key_type}");

            let derived = derive_hardened_platform_address_private_key(
                &seed(),
                network,
                0,
                0,
                key_type,
                index,
            )
            .expect("derives");
            assert_eq!(hex::encode(&*derived), private_key, "{key_type}");
            // The derived key is one an address of the key type can be made of.
            let public_key =
                AddressPublicKey::from_private_key(key_type, &derived).expect("a public key");
            assert_eq!(
                hex::encode(hash_single(public_key.data().as_slice())),
                public_key_sha256,
                "{key_type}"
            );
            assert!(matches!(public_key.address(), PlatformAddress::P2pqkh(_)));
        }
    }

    /// Pins the address a mnemonic owns, so that neither the path nor the hash can change
    /// unnoticed and other wallets have a vector to match: the first ML-DSA-65 address of
    /// account 0 of the test mnemonic, on mainnet and on testnet. The mainnet public key is the
    /// one key-wallet pins by its SHA-256 (`derivation_hardened::tests`, "Platform address
    /// ML-DSA-65 key").
    #[test]
    fn should_keep_the_first_address_of_a_mnemonic() {
        for (network, hash, string) in [
            (
                Network::Mainnet,
                "f88efca41aee97a4a268e61369a5d96c7f19544b54f96f562be70fac26d2a40c",
                "dash1qrugal9yrthf0f9zdrnpx6d9m9k87x25fd20jm6k90nsltpx62jqcddrycv",
            ),
            (
                Network::Testnet,
                "d95bdf5e780ea9607d2ca93bdeb74b348c2dd029117f45ae91e44476db446d45",
                "tdash1qrv4hh670q82jcra9j5nhh4hfv6gctws9ygh73dwj8jygakmg3k52zpkezw",
            ),
        ] {
            let private_key = derive_hardened_platform_address_private_key(
                &seed(),
                network,
                0,
                0,
                KeyType::ML_DSA_65,
                0,
            )
            .expect("derives");
            let public_key = AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &private_key)
                .expect("a public key");
            if network == Network::Mainnet {
                assert_eq!(
                    hex::encode(hash_single(public_key.data().as_slice())),
                    "9c96c6cd3f70b677d6b20fbb5b71890760340a43cc5571d02024f5384c41bafd"
                );
            }
            let address = public_key.address();
            assert_eq!(hex::encode(address.hash()), hash, "{network:?}");
            assert_eq!(address.to_bech32m_string(network), string, "{network:?}");
            assert!(matches!(address, PlatformAddress::P2pqkh(_)));
        }
    }

    #[test]
    fn should_derive_devnet_and_regtest_keys_on_the_testnet_path() {
        let testnet = derive_hardened_platform_address_private_key(
            &seed(),
            Network::Testnet,
            0,
            0,
            KeyType::ML_DSA_65,
            4,
        )
        .expect("derives");
        for network in [Network::Devnet, Network::Regtest] {
            let derived = derive_hardened_platform_address_private_key(
                &seed(),
                network,
                0,
                0,
                KeyType::ML_DSA_65,
                4,
            )
            .expect("derives");
            assert_eq!(derived, testnet, "{network:?}");
        }
    }

    /// An account, a key class, a key type and an index each name a different key.
    #[test]
    fn should_derive_a_different_key_at_every_level() {
        let derive = |account, key_class, key_type, index| {
            derive_hardened_platform_address_private_key(
                &seed(),
                Network::Testnet,
                account,
                key_class,
                key_type,
                index,
            )
            .expect("derives")
        };
        let base = derive(0, 0, KeyType::ML_DSA_65, 0);
        assert_ne!(derive(1, 0, KeyType::ML_DSA_65, 0), base);
        assert_ne!(derive(0, 1, KeyType::ML_DSA_65, 0), base);
        assert_ne!(derive(0, 0, KeyType::SLH_DSA_SHA2_128S, 0), base);
        assert_ne!(derive(0, 0, KeyType::ML_DSA_65, 1), base);
    }

    /// The tree derives an address key of exactly the key types an address may use.
    #[test]
    fn should_derive_only_the_key_types_an_address_may_use() {
        for key_type in KeyType::iter() {
            let path = hardened_platform_address_key_path(Network::Testnet, 0, 0, key_type, 0);
            assert_eq!(
                path.is_ok(),
                AddressPublicKey::is_allowed_key_type(key_type),
                "{key_type}"
            );
            assert_eq!(
                AddressPublicKey::hardened_tree_key_type(key_type).is_some(),
                AddressPublicKey::is_allowed_key_type(key_type),
                "{key_type}"
            );
        }
        // An identity key type the tree derives, which an address may not use.
        assert!(KeyType::ML_DSA_65_HASH256
            .hardened_tree_key_type()
            .is_some());
        assert_eq!(
            AddressPublicKey::hardened_tree_key_type(KeyType::ML_DSA_65_HASH256),
            None
        );
        // An address is a hash itself, so it takes the composite key and not its hash.
        assert_eq!(
            AddressPublicKey::hardened_tree_key_type(KeyType::ML_DSA_65_ECDSA_P384_HASH256),
            None
        );
    }

    #[test]
    fn should_refuse_an_index_of_a_hardened_child() {
        for (account, key_class, index) in [(1 << 31, 0, 0), (0, 1 << 31, 0), (0, 0, 1 << 31)] {
            assert!(hardened_platform_address_key_path(
                Network::Testnet,
                account,
                key_class,
                KeyType::ML_DSA_65,
                index
            )
            .is_err());
        }
    }
}
