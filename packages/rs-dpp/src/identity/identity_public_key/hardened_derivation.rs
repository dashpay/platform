//! Which identity keys key-wallet derives from a wallet's BIP39 seed alone, in which of its two
//! trees, at which path, and the private key it derives for them: the Dash hardened tree for the
//! post-quantum key types and the composite, and the Dash P-384 tree for `ECDSA_P384` (both
//! specified in dashpay/dips#206). The one rule the Rust wallet (`rs-platform-wallet`) and the
//! JavaScript wallets follow, so one mnemonic gives the same identity keys in every client. The
//! legacy JavaScript wallet reaches it through wasm-dpp's `deriveHardenedIdentityPrivateKey`,
//! which binds [`derive_hardened_identity_private_key`] and so derives the hardened tree's keys
//! only; a binding that derives every key type here binds
//! [`derive_seed_tree_identity_private_key`]. The secp256k1 identity keys are derived with
//! BIP32, which this module does not cover.

use key_wallet::bip32::ChildIndex;
use key_wallet::dip9::{HardenedKeyPath, HardenedKeyType, P384KeyPath};
use key_wallet::{derivation_hardened, derivation_p384};
use zeroize::Zeroizing;

use crate::dashcore::Network;
use crate::identity::KeyType;
use crate::ProtocolError;

/// The key-wallet tree an identity key of a type is derived in from a wallet's BIP39 seed alone.
/// A wallet made from an extended private key, or a watch-only one, has no such seed and derives
/// no key in either tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeedDerivationTree {
    /// The Dash hardened tree, under the key type's number: hardened children only, no extended
    /// public keys. [`HardenedKeyPath::identity_authentication`] gives the identity key path.
    Hardened(HardenedKeyType),
    /// The Dash P-384 tree, BIP32 on NIST P-384 for `ECDSA_P384` keys.
    /// [`P384KeyPath::identity_authentication`] gives the identity key path.
    P384,
}

impl KeyType {
    /// The key-wallet tree an identity key of this type is derived in from a wallet's BIP39 seed:
    /// the hardened tree, under Platform's number for the key type, for `ML_DSA_65`, `ML_KEM_768`,
    /// `ML_KEM_1024`, `SLH_DSA_SHA2_128S`, `ML_DSA_65_HASH256`, `ML_DSA_65_ECDSA_P384`,
    /// `ML_DSA_44`, `ML_KEM_768_ECDH_P384` and `ML_DSA_65_ECDSA_P384_HASH256`; the P-384 tree for
    /// `ECDSA_P384`. `None` for a key type neither tree derives: the secp256k1 family, which BIP32
    /// derives, BLS and the script hash. Each key type has a branch of its own, so no key pair is
    /// derived for two types, not even for a key and its hashed form. The match is exhaustive on
    /// purpose: a key type added later does not compile until it is placed.
    pub fn seed_derivation_tree(&self) -> Option<SeedDerivationTree> {
        match self {
            KeyType::ML_DSA_65 => Some(SeedDerivationTree::Hardened(HardenedKeyType::MlDsa65)),
            KeyType::ML_KEM_768 => Some(SeedDerivationTree::Hardened(HardenedKeyType::MlKem768)),
            KeyType::ML_KEM_1024 => Some(SeedDerivationTree::Hardened(HardenedKeyType::MlKem1024)),
            KeyType::SLH_DSA_SHA2_128S => Some(SeedDerivationTree::Hardened(
                HardenedKeyType::SlhDsaSha2128s,
            )),
            KeyType::ML_DSA_65_HASH256 => Some(SeedDerivationTree::Hardened(
                HardenedKeyType::MlDsa65Hash256,
            )),
            KeyType::ML_DSA_44 => Some(SeedDerivationTree::Hardened(HardenedKeyType::MlDsa44)),
            KeyType::ML_DSA_65_ECDSA_P384 => Some(SeedDerivationTree::Hardened(
                HardenedKeyType::MlDsa65EcdsaP384,
            )),
            KeyType::ECDSA_P384 => Some(SeedDerivationTree::P384),
            KeyType::ML_KEM_768_ECDH_P384 => Some(SeedDerivationTree::Hardened(
                HardenedKeyType::MlKem768EcdhP384,
            )),
            KeyType::ML_DSA_65_ECDSA_P384_HASH256 => Some(SeedDerivationTree::Hardened(
                HardenedKeyType::MlDsa65EcdsaP384Hash256,
            )),
            KeyType::ECDSA_SECP256K1
            | KeyType::BLS12_381
            | KeyType::ECDSA_HASH160
            | KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160 => None,
        }
    }

    /// The branch of the Dash hardened tree an identity key of this type is derived under, from
    /// [`KeyType::seed_derivation_tree`]: Platform's number for the key type, for the key types
    /// that tree derives. `None` for every other key type, `ECDSA_P384` included, which the P-384
    /// tree derives.
    pub fn hardened_tree_key_type(&self) -> Option<HardenedKeyType> {
        match self.seed_derivation_tree() {
            Some(SeedDerivationTree::Hardened(hardened_type)) => Some(hardened_type),
            Some(SeedDerivationTree::P384) | None => None,
        }
    }
}

/// `value` as the index of a hardened child of the tree, refused at 2^31 or more.
pub(crate) fn child_index(value: u32, name: &str) -> Result<ChildIndex, ProtocolError> {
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

/// The path in the Dash P-384 tree of the `ECDSA_P384` identity key at `identity_index` and
/// `key_index`: `m/9'/coin_type'/5'/0'/10'/identity_index'/key_index'`
/// (`P384KeyPath::identity_authentication`), the coin type chosen as in
/// [`hardened_identity_key_path`]. Refused for an index of 2^31 or more.
pub fn p384_identity_key_path(
    network: Network,
    identity_index: u32,
    key_index: u32,
) -> Result<P384KeyPath, ProtocolError> {
    Ok(P384KeyPath::identity_authentication(
        network,
        child_index(identity_index, "identity index")?,
        child_index(key_index, "key index")?,
    ))
}

/// Derives from a wallet's 64 byte BIP39 seed the private key of the identity key of `key_type`
/// at `identity_index` and `key_index`, at [`hardened_identity_key_path`], with key-wallet's
/// `derivation_hardened::derive_private_key`. The result is the private key in the form dpp
/// takes it (`KeyType::private_key_size`): the 32 byte seed of an ML-DSA-65 or SLH-DSA key pair,
/// the 64 byte seed `d || z` of an ML-KEM key pair, for `ML_DSA_65_ECDSA_P384` and
/// `ML_DSA_65_ECDSA_P384_HASH256` the 32 byte ML-DSA-65 seed then the 48 byte P-384 scalar, or for
/// `ML_KEM_768_ECDH_P384` the 64 byte ML-KEM seed then the 48 byte P-384 scalar. Both halves of a composite key are derived for
/// that key type alone: neither is the key of another type at the same path. Refused for a key type the hardened tree does
/// not derive, `ECDSA_P384` included ([`derive_seed_tree_identity_private_key`] derives every
/// type of both trees). Wiped on drop.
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

/// Derives from a wallet's 64 byte BIP39 seed the private key of the identity key of `key_type`
/// at `identity_index` and `key_index`, in the tree [`KeyType::seed_derivation_tree`] places the
/// type in: [`derive_hardened_identity_private_key`] for a hardened tree type, and for
/// `ECDSA_P384` the 48 byte scalar at [`p384_identity_key_path`], with key-wallet's
/// `derivation_p384::derive_extended_private_key`. Refused for a key type neither tree derives
/// (the secp256k1 family, BLS, the script hash). Wiped on drop.
pub fn derive_seed_tree_identity_private_key(
    seed: &[u8; 64],
    network: Network,
    key_type: KeyType,
    identity_index: u32,
    key_index: u32,
) -> Result<Zeroizing<Vec<u8>>, ProtocolError> {
    match key_type.seed_derivation_tree() {
        Some(SeedDerivationTree::Hardened(_)) => {
            derive_hardened_identity_private_key(seed, network, key_type, identity_index, key_index)
        }
        Some(SeedDerivationTree::P384) => {
            let path = p384_identity_key_path(network, identity_index, key_index)?;
            let key = derivation_p384::derive_extended_private_key(seed, &path).map_err(|e| {
                ProtocolError::Generic(format!(
                    "could not derive the {key_type} key at identity {identity_index}, key \
                     {key_index}: {e}"
                ))
            })?;
            Ok(Zeroizing::new(key.secret_key().to_bytes().to_vec()))
        }
        None => Err(ProtocolError::Generic(format!(
            "{key_type} identity keys are not derived from the seed alone"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::hash::hash_single;
    use key_wallet::dip9::ApplicationKeyPurpose;
    use key_wallet::Mnemonic;

    // key-wallet's `derivation_hardened` and `derivation_p384` test mnemonic
    const MNEMONIC: &str =
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    fn seed() -> Zeroizing<[u8; 64]> {
        Mnemonic::from_phrase(MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("")
    }

    /// The data an identity holds for the private key `private_key` of `key_type`.
    fn public_key_data(key_type: KeyType, private_key: &[u8]) -> Vec<u8> {
        key_type
            .public_key_data_from_private_key_slice(private_key, Network::Mainnet)
            .expect("the public key of the derived key")
    }

    /// key-wallet's pinned vectors (`derivation_hardened::tests`, `derivation_p384::tests`, and
    /// the test vectors of dashpay/dips#206), each checked there against a separate
    /// implementation: the path, the private key, and the public key (P-384) or the SHA-256 of
    /// the public key (the hardened tree) dpp computes from it.
    #[test]
    fn should_derive_the_identity_keys_key_wallet_pins() {
        for (network, key_type, identity_index, key_index, path, private_key, public_key) in [
            (
                Network::Testnet,
                KeyType::ML_DSA_65,
                1,
                2,
                "m/9'/1'/5'/0'/5'/1'/2'",
                "47ec49862f0eff151083bbf7c09bb6dca920fc7050bcbc91120028f58f061fdf",
                "20bb003de00cd2656b638d6271497430db26f2bac337bad14b94d1497ef61483",
            ),
            (
                Network::Mainnet,
                KeyType::ML_DSA_65,
                0,
                0,
                "m/9'/5'/5'/0'/5'/0'/0'",
                "49292269c9b7a3617e500d3d6106a565539e73763d5e9decb7e76c6584972b17",
                "9a1f7fcaceac203a1b362671c18807a75abf6b8edfb135f164bde765382f5945",
            ),
            (
                Network::Mainnet,
                KeyType::SLH_DSA_SHA2_128S,
                0,
                0,
                "m/9'/5'/5'/0'/8'/0'/0'",
                "cc98baa251f7222545a3dcdc02a463b8b9d67defe1abfb37b9bb57cd2712db41",
                "dbd4be9205dfb8d14ccb40335d7bc173f5084772aec42cd503bb9af625ba1b5d",
            ),
            (
                Network::Mainnet,
                KeyType::ML_DSA_65_HASH256,
                0,
                0,
                "m/9'/5'/5'/0'/9'/0'/0'",
                "3f16dc6a80366e55bfa8e21a87c9da00a2954eb05ee2059c5af8884904196f13",
                // An ML_DSA_65_HASH256 identity key holds the SHA-256 of the public key.
                "af9b7dbe024de43ee6f24fbcb63d6110aef9e69786c237227c9db8c4e25b2c7d",
            ),
            (
                Network::Mainnet,
                KeyType::ML_DSA_65_ECDSA_P384,
                0,
                0,
                "m/9'/5'/5'/0'/11'/0'/0'",
                "691fe6336c332b8b4e4c15e7e1deb170c0c80a4e3b3adac05f1f612a2ffbb2b9b71ef91d32ae3c6763af3897275b4b701e0d2fdf1c2a88b362ccdf8bacba63efbc458bdf52a09d7d6863cf0bc8216fe9",
                "77e579d9cf70a599ab17567bcee87141a21c60aa641f142d16e2180e8dd6ba82",
            ),
            (
                Network::Mainnet,
                KeyType::ECDSA_P384,
                0,
                0,
                "m/9'/5'/5'/0'/10'/0'/0'",
                "6b2093d435d053097917a9984f633aaea89c5f7963aeca304267f4db391077e3ad7d2fe76177e3d7608480db6c7aec95",
                "029fc999543dd78e6ecb086e76d21b94c84bfa76ba06e358421b5e8e47439a351972afb5446f72ffa8e9ffffabd881e05f",
            ),
            (
                Network::Testnet,
                KeyType::ECDSA_P384,
                1,
                2,
                "m/9'/1'/5'/0'/10'/1'/2'",
                "7af6fe78e83ee778e6c059684480001bd0024e90e2eb567badab1abce4ff365ad75e66f7974eccb33b353fa2205dd595",
                "02f18a8354677251aa35ee6e654458893134c1cdcfd67fa0e13fa83af79a8fc16cc3252702007f1fce95ee51bf0bb3655d",
            ),
            (
                Network::Mainnet,
                KeyType::ML_DSA_44,
                0,
                0,
                "m/9'/5'/5'/0'/12'/0'/0'",
                "eeebfe568a0e12facfe364ef6da072a4b2d40db9ee546d67a1471eea05cbf155",
                "745357017ce93e20c8910e97002b77ec0c252e324880e0afae30f203d070a5f7",
            ),
            (
                Network::Mainnet,
                KeyType::ML_KEM_768_ECDH_P384,
                0,
                0,
                "m/9'/5'/5'/0'/13'/0'/0'",
                "cd79273adbea172b73ee63e1c44ec50c3f831be26b0bebbefc97cb7cf711d079db805d18ca5b34bd3b2b6ab30d249b20da8935f707fc46a784db2fe17a6e43c785e360bdf41297398181173f9b97bd12383aca44fc057e24af041a389e5daa9dba369a68464edbedd19a9f7a9ac6c5c9",
                "77b5088be5a4ce7594f7cdb928ff81948c600c80e6d63382f4817d62f5b64b79",
            ),
            (
                Network::Mainnet,
                KeyType::ML_DSA_65_ECDSA_P384_HASH256,
                0,
                0,
                "m/9'/5'/5'/0'/14'/0'/0'",
                "0cc92ec9e84604cc1e97922895f81490c3a0788045b2f51db80206afa73f7fc693449d68b82f570afc151b81eae9f0eb6defe4b08084368c3e4b2d27cc09d3ea9a6dcad31ce7c825bc26a9c0212522f6",
                // An ML_DSA_65_ECDSA_P384_HASH256 identity key holds the SHA-256 of the public key.
                "891a193b50a9cfe5a0593254265d5edca926fbaa91394df1674f3dfdc7b4cf45",
            ),
        ] {
            let key_path = match key_type.seed_derivation_tree() {
                Some(SeedDerivationTree::Hardened(_)) => {
                    hardened_identity_key_path(network, key_type, identity_index, key_index)
                        .expect("a hardened key type")
                        .path()
                        .to_string()
                }
                Some(SeedDerivationTree::P384) => {
                    p384_identity_key_path(network, identity_index, key_index)
                        .expect("an index below 2^31")
                        .path()
                        .to_string()
                }
                None => panic!("{key_type} is derived from the seed"),
            };
            assert_eq!(key_path, path, "{key_type}");

            let derived = derive_seed_tree_identity_private_key(
                &seed(),
                network,
                key_type,
                identity_index,
                key_index,
            )
            .expect("derives");
            assert_eq!(hex::encode(&*derived), private_key, "{key_type}");
            assert_eq!(derived.len(), key_type.private_key_size(), "{key_type}");

            let data = public_key_data(key_type, &derived);
            let derived_public_key = match key_type {
                // The compressed point, and the hash a hashed key holds.
                KeyType::ECDSA_P384
                | KeyType::ML_DSA_65_HASH256
                | KeyType::ML_DSA_65_ECDSA_P384_HASH256 => hex::encode(&data),
                _ => hex::encode(hash_single(&data)),
            };
            assert_eq!(derived_public_key, public_key, "{key_type}");
        }
    }

    /// Neither key-wallet nor dashpay/dips#206 pins an ML-KEM key at an identity path. These
    /// private keys were checked against a separate implementation of the hardened tree as
    /// dashpay/dips#206 specifies it (Python's `hmac` and `hashlib`); the SHA-256 of the
    /// encapsulation key was computed with dpp, whose reading of key-wallet's ML-KEM seed
    /// `should_read_key_wallets_ml_kem_seed_as_the_seed_dpp_takes` checks against key-wallet's
    /// independently checked vectors.
    #[test]
    fn should_derive_ml_kem_identity_keys_at_the_key_types_number() {
        for (network, key_type, identity_index, key_index, path, private_key, public_key_sha256) in [
            (
                Network::Mainnet,
                KeyType::ML_KEM_768,
                0,
                0,
                "m/9'/5'/5'/0'/6'/0'/0'",
                "03643915c53f9dad5c977566f76e4192be7a33cca4b17f3e13a84aa861c0d0352d4b22f6a34c8d51a9b19f9f284266c024edb46a683e47a5bcc4337dc75d831e",
                "e56c40c084b864832ee8c5847aec6e04a5692fd24bc96f258456d9430b69a573",
            ),
            (
                Network::Testnet,
                KeyType::ML_KEM_1024,
                1,
                2,
                "m/9'/1'/5'/0'/7'/1'/2'",
                "11014b8c4f0b9782ef93e687d5935afe91bfd19bc9321124b7fb740b4682a59c34905614e7677bff917a576bddd2a51173e0f363cf62ff3190211627817261e3",
                "6815727c287f5def757a4b5d0f183c292f0c2e035cb58c3a31a5899099be3dac",
            ),
        ] {
            let key_path = hardened_identity_key_path(network, key_type, identity_index, key_index)
                .expect("a hardened key type");
            assert_eq!(key_path.path().to_string(), path, "{key_type}");

            let derived = derive_seed_tree_identity_private_key(
                &seed(),
                network,
                key_type,
                identity_index,
                key_index,
            )
            .expect("derives");
            assert_eq!(hex::encode(&*derived), private_key, "{key_type}");
            let data = public_key_data(key_type, &derived);
            assert_eq!(
                data.len(),
                key_type
                    .ml_kem_parameter_set()
                    .expect("an ML-KEM key type")
                    .encapsulation_key_size(),
                "{key_type}"
            );
            assert_eq!(
                hex::encode(hash_single(&data)),
                public_key_sha256,
                "{key_type}"
            );
        }
    }

    /// key-wallet's ML-KEM vectors (`derivation_hardened::tests`, hardened vectors 10 and 11 of
    /// dashpay/dips#206), at the application encryption paths key-wallet pins them at: the 64
    /// bytes key-wallet derives are the seed `d || z` dpp makes the encapsulation key from.
    #[test]
    fn should_read_key_wallets_ml_kem_seed_as_the_seed_dpp_takes() {
        for (network, key_type, hardened_type, purpose, rotation, private_key, public_key_sha256) in [
            (
                Network::Mainnet,
                KeyType::ML_KEM_768,
                HardenedKeyType::MlKem768,
                ApplicationKeyPurpose::Encryption,
                0,
                "11ca9e9a3ed25c694e737aff0b4ceb3af65c91876a7b978bfbf28d891ae2e85a7510a939b70983cddfe4ccabe72b99ebad09884a3aadaccfa47ec7c916ad3952",
                "10205f7de97adf6e94af898b5d98de6a87dfadf8ecb6ed8a507d1cee72df951d",
            ),
            (
                Network::Testnet,
                KeyType::ML_KEM_1024,
                HardenedKeyType::MlKem1024,
                ApplicationKeyPurpose::Decryption,
                1,
                "a57666fb62341ef717fdb100b71f14d0f4bc457a1da05a1d8e9c3fa154ec2f2929f073b3670124aae5235f6c0f1484aad6b4a32a32ab899f3b0775c7c544aa43",
                "2a0613ed8720c80d92825c3f677c41fe4dde65867bc29283ab2f192722d77786",
            ),
        ] {
            assert_eq!(key_type.hardened_tree_key_type(), Some(hardened_type));
            let key_path = HardenedKeyPath::application_encryption(
                network,
                hardened_type,
                [0x11; 32],
                [0x33; 32],
                purpose,
                ChildIndex::new_const(rotation),
            );
            let derived =
                derivation_hardened::derive_private_key(&seed(), &key_path).expect("derives");
            assert_eq!(hex::encode(&*derived), private_key, "{key_type}");
            assert_eq!(
                hex::encode(hash_single(public_key_data(key_type, &derived))),
                public_key_sha256,
                "{key_type}"
            );
        }
    }

    /// Every key type is placed in one tree or none: the hardened tree's types are the ones
    /// `hardened_tree_key_type` names, `ECDSA_P384` alone is in the P-384 tree, and the key type
    /// level of each hardened type is Platform's number for the key type.
    #[test]
    fn should_place_each_key_type_in_one_tree_at_its_number() {
        for key_type in KeyType::all_key_types() {
            match key_type.seed_derivation_tree() {
                Some(SeedDerivationTree::Hardened(hardened_type)) => {
                    assert_eq!(
                        key_type.hardened_tree_key_type(),
                        Some(hardened_type),
                        "{key_type}"
                    );
                    assert_eq!(u32::from(hardened_type), key_type as u32, "{key_type}");
                }
                Some(SeedDerivationTree::P384) => {
                    assert_eq!(key_type, KeyType::ECDSA_P384);
                    assert_eq!(key_type.hardened_tree_key_type(), None);
                }
                None => {
                    assert!(
                        matches!(
                            key_type,
                            KeyType::ECDSA_SECP256K1
                                | KeyType::BLS12_381
                                | KeyType::ECDSA_HASH160
                                | KeyType::BIP13_SCRIPT_HASH
                                | KeyType::EDDSA_25519_HASH160
                        ),
                        "{key_type}"
                    );
                    assert_eq!(key_type.hardened_tree_key_type(), None, "{key_type}");
                }
            }
        }
    }

    #[test]
    fn should_derive_devnet_and_regtest_keys_on_the_testnet_path() {
        for key_type in [
            KeyType::ML_DSA_65,
            KeyType::ML_KEM_768,
            KeyType::ECDSA_P384,
            KeyType::ML_DSA_65_ECDSA_P384,
            KeyType::ML_KEM_768_ECDH_P384,
            KeyType::ML_DSA_65_ECDSA_P384_HASH256,
        ] {
            let testnet =
                derive_seed_tree_identity_private_key(&seed(), Network::Testnet, key_type, 1, 2)
                    .expect("derives");
            for network in [Network::Devnet, Network::Regtest] {
                let derived =
                    derive_seed_tree_identity_private_key(&seed(), network, key_type, 1, 2)
                        .expect("derives");
                assert_eq!(derived, testnet, "{key_type} {network:?}");
            }
        }
    }

    #[test]
    fn should_refuse_key_types_neither_tree_derives() {
        for key_type in [
            KeyType::ECDSA_SECP256K1,
            KeyType::BLS12_381,
            KeyType::ECDSA_HASH160,
            KeyType::BIP13_SCRIPT_HASH,
            KeyType::EDDSA_25519_HASH160,
        ] {
            assert_eq!(key_type.seed_derivation_tree(), None, "{key_type}");
            assert!(
                derive_seed_tree_identity_private_key(&seed(), Network::Testnet, key_type, 0, 0)
                    .is_err(),
                "{key_type}"
            );
        }
    }

    /// `ECDSA_P384` is in the P-384 tree, so the hardened tree's functions refuse it.
    #[test]
    fn should_refuse_an_ecdsa_p384_key_in_the_hardened_tree() {
        assert!(hardened_identity_key_path(Network::Testnet, KeyType::ECDSA_P384, 0, 0).is_err());
        assert!(derive_hardened_identity_private_key(
            &seed(),
            Network::Testnet,
            KeyType::ECDSA_P384,
            0,
            0
        )
        .is_err());
    }

    #[test]
    fn should_refuse_an_index_of_a_hardened_child() {
        for key_type in [KeyType::ML_DSA_65, KeyType::ECDSA_P384] {
            for (identity_index, key_index) in [(1 << 31, 0), (0, 1 << 31)] {
                assert!(
                    derive_seed_tree_identity_private_key(
                        &seed(),
                        Network::Testnet,
                        key_type,
                        identity_index,
                        key_index
                    )
                    .is_err(),
                    "{key_type} ({identity_index}, {key_index})"
                );
            }
        }
        assert!(p384_identity_key_path(Network::Testnet, 1 << 31, 0).is_err());
        assert!(p384_identity_key_path(Network::Testnet, 0, 1 << 31).is_err());
    }
}
