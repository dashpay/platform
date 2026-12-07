//! Which identity keys key-wallet's Dash hardened tree derives, at which path, and the private
//! key it derives for them. The one rule the Rust wallet (`rs-platform-wallet`) and the
//! JavaScript wallet (through wasm-dpp) follow, so one mnemonic gives the same identity keys in
//! every client.

use key_wallet::bip32::ChildIndex;
use key_wallet::derivation_hardened;
use key_wallet::dip9::{HardenedKeyPath, HardenedKeyType};
use zeroize::Zeroizing;

use crate::dashcore::Network;
use crate::identity::KeyType;
use crate::ProtocolError;

impl KeyType {
    /// The branch of the Dash hardened tree an identity key of this type is derived under:
    /// Platform's number for the key type, for the post-quantum signing keys. `None` for a key
    /// type the tree does not derive: the secp256k1 family, which BIP32 derives, and BLS, the
    /// script hash, the ML-KEM, the ECDSA_P384 and the ML_DSA_65_ECDSA_P384 keys, which no wallet
    /// derives. The match is exhaustive on purpose: a key type added later does not compile until
    /// it is placed.
    pub fn hardened_tree_key_type(&self) -> Option<HardenedKeyType> {
        match self {
            KeyType::ML_DSA_65 => Some(HardenedKeyType::MlDsa65),
            KeyType::SLH_DSA_SHA2_128S => Some(HardenedKeyType::SlhDsaSha2128s),
            KeyType::ML_DSA_65_HASH256 => Some(HardenedKeyType::MlDsa65Hash256),
            KeyType::ML_DSA_44 => Some(HardenedKeyType::MlDsa44),
            KeyType::ECDSA_SECP256K1
            | KeyType::BLS12_381
            | KeyType::ECDSA_HASH160
            | KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160
            | KeyType::ML_KEM_768
            | KeyType::ML_KEM_1024
            | KeyType::ECDSA_P384
            | KeyType::ML_DSA_65_ECDSA_P384 => None,
        }
    }
}

fn child_index(value: u32, name: &str) -> Result<ChildIndex, ProtocolError> {
    ChildIndex::new(value)
        .map_err(|e| ProtocolError::Generic(format!("invalid {name} {value}: {e}")))
}

/// The path in the Dash hardened tree of the identity key of `key_type` at `identity_index` and
/// `key_index`: `m/9'/coin_type'/5'/0'/key_type'/identity_index'/key_index'`
/// (`HardenedKeyPath::identity_authentication`), the coin type being mainnet's for
/// [`Network::Mainnet`] and testnet's for every other network. Refused for a key type the tree
/// does not derive ([`KeyType::hardened_tree_key_type`]) and for an index of 2^31 or more.
pub fn hardened_identity_key_path(
    network: Network,
    key_type: KeyType,
    identity_index: u32,
    key_index: u32,
) -> Result<HardenedKeyPath, ProtocolError> {
    let hardened_type = key_type.hardened_tree_key_type().ok_or_else(|| {
        ProtocolError::Generic(format!(
            "{key_type} identity keys are not derived in the hardened tree"
        ))
    })?;
    Ok(HardenedKeyPath::identity_authentication(
        network,
        hardened_type,
        child_index(identity_index, "identity index")?,
        child_index(key_index, "key index")?,
    ))
}

/// Derives from a wallet's 64 byte BIP39 seed the private key of the identity key of `key_type`
/// at `identity_index` and `key_index`, at [`hardened_identity_key_path`], with key-wallet's
/// `derivation_hardened::derive_private_key`. The result is the private key in the form dpp
/// signs with: the 32 byte seed of the key pair. Wiped on drop.
pub fn derive_hardened_identity_private_key(
    seed: &[u8; 64],
    network: Network,
    key_type: KeyType,
    identity_index: u32,
    key_index: u32,
) -> Result<Zeroizing<Vec<u8>>, ProtocolError> {
    let path = hardened_identity_key_path(network, key_type, identity_index, key_index)?;
    derivation_hardened::derive_private_key(seed, &path).map_err(|e| {
        ProtocolError::Generic(format!(
            "could not derive the {key_type} key at identity {identity_index}, key {key_index}: {e}"
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use key_wallet::Mnemonic;

    // key-wallet's `derivation_hardened` test mnemonic
    const MNEMONIC: &str =
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    fn seed() -> Zeroizing<[u8; 64]> {
        Mnemonic::from_phrase(MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("")
    }

    /// key-wallet's pinned vectors (`derivation_hardened::tests`): the path and private key of
    /// each post-quantum signing key type.
    #[test]
    fn should_derive_the_keys_key_wallet_pins() {
        for (network, key_type, identity_index, key_index, path, private_key) in [
            (
                Network::Testnet,
                KeyType::ML_DSA_65,
                1,
                2,
                "m/9'/1'/5'/0'/5'/1'/2'",
                "47ec49862f0eff151083bbf7c09bb6dca920fc7050bcbc91120028f58f061fdf",
            ),
            (
                Network::Mainnet,
                KeyType::ML_DSA_65,
                0,
                0,
                "m/9'/5'/5'/0'/5'/0'/0'",
                "49292269c9b7a3617e500d3d6106a565539e73763d5e9decb7e76c6584972b17",
            ),
            (
                Network::Mainnet,
                KeyType::SLH_DSA_SHA2_128S,
                0,
                0,
                "m/9'/5'/5'/0'/8'/0'/0'",
                "cc98baa251f7222545a3dcdc02a463b8b9d67defe1abfb37b9bb57cd2712db41",
            ),
            (
                Network::Mainnet,
                KeyType::ML_DSA_65_HASH256,
                0,
                0,
                "m/9'/5'/5'/0'/9'/0'/0'",
                "3f16dc6a80366e55bfa8e21a87c9da00a2954eb05ee2059c5af8884904196f13",
            ),
            (
                Network::Mainnet,
                KeyType::ML_DSA_44,
                0,
                0,
                "m/9'/5'/5'/0'/12'/0'/0'",
                "eeebfe568a0e12facfe364ef6da072a4b2d40db9ee546d67a1471eea05cbf155",
            ),
        ] {
            let key_path = hardened_identity_key_path(network, key_type, identity_index, key_index)
                .expect("a hardened key type");
            assert_eq!(key_path.path().to_string(), path, "{key_type}");

            let derived = derive_hardened_identity_private_key(
                &seed(),
                network,
                key_type,
                identity_index,
                key_index,
            )
            .expect("derives");
            assert_eq!(hex::encode(&*derived), private_key, "{key_type}");
        }
    }

    #[test]
    fn should_derive_devnet_and_regtest_keys_on_the_testnet_path() {
        let testnet = derive_hardened_identity_private_key(
            &seed(),
            Network::Testnet,
            KeyType::ML_DSA_65,
            1,
            2,
        )
        .expect("derives");
        for network in [Network::Devnet, Network::Regtest] {
            let derived =
                derive_hardened_identity_private_key(&seed(), network, KeyType::ML_DSA_65, 1, 2)
                    .expect("derives");
            assert_eq!(derived, testnet, "{network:?}");
        }
    }

    #[test]
    fn should_refuse_key_types_the_tree_does_not_derive() {
        for key_type in [
            KeyType::ECDSA_SECP256K1,
            KeyType::BLS12_381,
            KeyType::ECDSA_HASH160,
            KeyType::BIP13_SCRIPT_HASH,
            KeyType::EDDSA_25519_HASH160,
            KeyType::ML_KEM_768,
            KeyType::ML_KEM_1024,
            KeyType::ECDSA_P384,
            KeyType::ML_DSA_65_ECDSA_P384,
        ] {
            assert_eq!(key_type.hardened_tree_key_type(), None, "{key_type}");
            assert!(
                hardened_identity_key_path(Network::Testnet, key_type, 0, 0).is_err(),
                "{key_type}"
            );
        }
    }

    #[test]
    fn should_refuse_an_index_of_a_hardened_child() {
        assert!(
            hardened_identity_key_path(Network::Testnet, KeyType::ML_DSA_65, 1 << 31, 0).is_err()
        );
        assert!(
            hardened_identity_key_path(Network::Testnet, KeyType::ML_DSA_65, 0, 1 << 31).is_err()
        );
    }
}
