//! The Core addresses a DashPay contact request through a key exchange gives the contact
//! (`privateContactRequestV2.addressRoots`, protocol version 16), derived from the sender's
//! BIP39 seed. A client's rule: no node derives an address, and the chain stores the roots
//! encrypted.
//!
//! Each address pays to `OP_2 <root>` (dashpay/dips#202). Its root is that of a script tree of two
//! leaves, one spent with an ML-DSA-65 key and one with an SLH-DSA-SHA2-128s key. Either leaf alone
//! spends it. So if one scheme is broken, the output is safe only once consensus refuses that
//! scheme, and the other leaf keeps it spendable then. Both keys are in the Dash hardened tree
//! (dashpay/dips#206), at `m/9'/coin_type'/15'/account'/key_type'/own id'/contact id'/index'`.
//!
//! The path has no level for the form of the address, so a key at it belongs into this tree of two
//! and into no other one, above all not into an address of one leaf. This module gives roots and no
//! key, so no caller can put one anywhere else.
//!
//! It is here, beside the wallet's other hardened keys, and not in `platform-encryption`, where a
//! request's account reference is: that crate has none of `dashcore`'s script types.

use key_wallet::derivation_hardened;
use key_wallet::dip9::{HardenedKeyPath, HardenedKeyType};
use platform_value::Identifier;

use crate::dashcore::{Network, ScriptBuf, ScriptMerkleRoot};
use crate::identity::hardened_derivation::child_index;
use crate::util::{ml_dsa_65, slh_dsa_sha2_128s};
use crate::ProtocolError;

/// How many addresses one contact request gives.
pub const DASHPAY_ADDRESS_ROOTS_PER_REQUEST: usize = 16;

/// How many requests one identity can send one contact: a request's version takes 4 bits of its
/// account reference.
pub const DASHPAY_REQUEST_VERSIONS: u32 = 16;

/// Whose addresses these are, and to whom they are given.
struct Receiving<'a> {
    seed: &'a [u8; 64],
    network: Network,
    account: u32,
    own_id: &'a Identifier,
    contact_id: &'a Identifier,
}

impl Receiving<'_> {
    /// The private key of `key_type` at `index`, as key-wallet derives it, handed to `public_key`.
    fn public_key<T>(
        &self,
        key_type: HardenedKeyType,
        index: u32,
        public_key: impl FnOnce(&[u8]) -> Result<T, ProtocolError>,
    ) -> Result<T, ProtocolError> {
        let path = HardenedKeyPath::dashpay_receiving_funds(
            self.network,
            child_index(self.account, "account")?,
            key_type,
            self.own_id.to_buffer(),
            self.contact_id.to_buffer(),
            child_index(index, "address index")?,
        );
        let private_key = derivation_hardened::derive_private_key(self.seed, &path)
            .map_err(|e| ProtocolError::Generic(format!("no key at address index {index}: {e}")))?;
        public_key(&private_key)
    }

    /// The hash of the leaf an ML-DSA-65 signature spends the address at `index` with, then of the
    /// one an SLH-DSA-SHA2-128s signature does.
    fn leaves(&self, index: u32) -> Result<[ScriptMerkleRoot; 2], ProtocolError> {
        let ml_dsa = self.public_key(HardenedKeyType::MlDsa65, index, |private_key| {
            let seed = ml_dsa_65::seed_from_private_key(private_key)?;
            sized(ml_dsa_65::public_key_from_seed(seed))
        })?;
        let slh_dsa = self.public_key(HardenedKeyType::SlhDsaSha2128s, index, |private_key| {
            let seed = slh_dsa_sha2_128s::seed_from_private_key(private_key)?;
            sized(slh_dsa_sha2_128s::public_key_from_seed(seed))
        })?;
        Ok([
            ScriptMerkleRoot::from_leaf(&ScriptBuf::new_ml_dsa_65_leaf(&ml_dsa)),
            ScriptMerkleRoot::from_leaf(&ScriptBuf::new_slh_dsa_sha2_128s_leaf(&slh_dsa)),
        ])
    }

    fn root(&self, index: u32) -> Result<[u8; 32], ProtocolError> {
        let [ml_dsa, slh_dsa] = self.leaves(index)?;
        Ok(ScriptMerkleRoot::from_branches(ml_dsa, slh_dsa).to_byte_array())
    }
}

fn sized<const LEN: usize>(public_key: Vec<u8>) -> Result<[u8; LEN], ProtocolError> {
    public_key.try_into().map_err(|key: Vec<u8>| {
        ProtocolError::Generic(format!("a public key of {} bytes, not {LEN}", key.len()))
    })
}

/// Each root of `indexes`. Making the SLH-DSA key is nearly all of the work, some 10 ms on a
/// desktop, and the roots do not depend on each other: each has a thread of its own, which has the
/// stack making the keys takes too.
#[cfg(not(target_arch = "wasm32"))]
fn roots_at<const N: usize>(
    receiving: &Receiving<'_>,
    indexes: [u32; N],
) -> [Result<[u8; 32], ProtocolError>; N] {
    std::thread::scope(|scope| {
        indexes
            .map(|index| {
                let root = move || receiving.root(index);
                let thread = std::thread::Builder::new().spawn_scoped(scope, root);
                (index, thread)
            })
            .map(|(index, thread)| match thread {
                Ok(thread) => thread
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                // The system gives no more threads: this one makes it
                Err(_) => receiving.root(index),
            })
    })
}

#[cfg(target_arch = "wasm32")]
fn roots_at<const N: usize>(
    receiving: &Receiving<'_>,
    indexes: [u32; N],
) -> [Result<[u8; 32], ProtocolError>; N] {
    indexes.map(|index| receiving.root(index))
}

/// The script tree roots of the 16 addresses at which the identity `own_id` receives from
/// `contact_id`, as its contact request of `request_version` gives them (`addressRoots`): those at
/// the indexes `16 * request_version` to `16 * request_version + 15` of `account`, in that order.
///
/// Every wallet of one recovery phrase derives the same ones, and a request that was sent cannot be
/// changed, so neither can this rule. Refused for a version past the last one
/// ([`DASHPAY_REQUEST_VERSIONS`]) and for an account of 2^31 or more.
///
/// Nothing may be paid to an address of these yet. Until Dash Core activates the output type,
/// anyone can spend such an output.
pub fn derive_dashpay_address_roots(
    seed: &[u8; 64],
    network: Network,
    account: u32,
    own_id: &Identifier,
    contact_id: &Identifier,
    request_version: u32,
) -> Result<[[u8; 32]; DASHPAY_ADDRESS_ROOTS_PER_REQUEST], ProtocolError> {
    if request_version >= DASHPAY_REQUEST_VERSIONS {
        return Err(ProtocolError::Generic(format!(
            "a contact request has no version {request_version}: the last one is {}",
            DASHPAY_REQUEST_VERSIONS - 1
        )));
    }
    let receiving = Receiving {
        seed,
        network,
        account,
        own_id,
        contact_id,
    };
    let first = request_version * DASHPAY_ADDRESS_ROOTS_PER_REQUEST as u32;
    let mut roots = [[0; 32]; DASHPAY_ADDRESS_ROOTS_PER_REQUEST];
    let indexes = std::array::from_fn(|nth| first + nth as u32);
    for (root, derived) in roots.iter_mut().zip(roots_at::<16>(&receiving, indexes)) {
        *root = derived?;
    }
    Ok(roots)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::hash::hash_single;
    use key_wallet::Mnemonic;
    use zeroize::Zeroizing;

    const MNEMONIC: &str =
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    const OWN: Identifier = Identifier::new([0x11; 32]);
    const CONTACT: Identifier = Identifier::new([0x22; 32]);

    fn seed() -> Zeroizing<[u8; 64]> {
        Mnemonic::from_phrase(MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("")
    }

    /// One address, with every step from its keys to its root.
    struct Vector {
        network: Network,
        account: u32,
        ids: (Identifier, Identifier),
        index: u32,
        ml_dsa_public_key_sha256: &'static str,
        slh_dsa_public_key: &'static str,
        ml_dsa_leaf: &'static str,
        slh_dsa_leaf: &'static str,
        root: &'static str,
    }

    /// Computed outside this code, with Python and OpenSSL.
    const VECTORS: [Vector; 6] = [
        Vector {
            network: Network::Mainnet,
            account: 0,
            ids: (OWN, CONTACT),
            index: 0,
            ml_dsa_public_key_sha256:
                "2a21b1e59b84a89f6b599c30fb3515efdf4cdafd4866913c882c580343e05002",
            slh_dsa_public_key: "f27a5a775c31ca627a7e8906e944f7e29585aab641fbbde8e5d9158f5571ad54",
            ml_dsa_leaf: "789891590fb721e1920e1aa8aef5cefc5cc9cd5cda570f3e3b15ecf6d71c3597",
            slh_dsa_leaf: "832b265b0fb145b72feec7949f186823f2ed0d6e63423bf67c8189dd33916842",
            root: "0d084fab5f8958d59a4f4c787f6a87ff1fd9ed8ad0e3ad9ca71a7c60ab9a7f47",
        },
        Vector {
            network: Network::Mainnet,
            account: 0,
            ids: (OWN, CONTACT),
            index: 15,
            ml_dsa_public_key_sha256:
                "d3e5db5301280b7653bd972b094aac060bdc19cafd1f960421d5b85ede71e156",
            slh_dsa_public_key: "f1d29384b24cc1f433af26bf7029b595ace9888d924a35fc561def29d0372d9a",
            ml_dsa_leaf: "6023c6c9b733ef9c796df5a1ba013538ce3c68541cb10f9b0633969ee0fc8ca2",
            slh_dsa_leaf: "87a482b5829416beab0a51941f73e89dd973de8cf227becbc02f46200e627619",
            root: "6cc57d3f897464b8a0600990c003051897cdb8857595eaf3d477acad56eabd58",
        },
        Vector {
            network: Network::Mainnet,
            account: 0,
            ids: (OWN, CONTACT),
            index: 16,
            ml_dsa_public_key_sha256:
                "de8892431b6dde4eb59d27fe52dda885e158c163d88a03632b88a4b14bd5d93e",
            slh_dsa_public_key: "8c8a5e8663b32d861e125503d4775daa1cd9378a012caf73b7e08aa685f814c6",
            ml_dsa_leaf: "ad2b6b26e72deda2c166406227c970093ef4c413ef613dd24a884b84529fd094",
            slh_dsa_leaf: "5aadaa060d7c9a7c4fc56773cba5578ea6ff21e3810f71a4f11497d9b3f4821d",
            root: "42fd9a8c7569f0dd1872715a8f82f5e4cd16bd4eb06076403b968cd380e321f1",
        },
        Vector {
            network: Network::Mainnet,
            account: 0,
            ids: (OWN, CONTACT),
            index: 255,
            ml_dsa_public_key_sha256:
                "4be8c5b956f978f42f0ed43e71a8b3ad639611f969e0a90bc4ae93c6a6d67d08",
            slh_dsa_public_key: "9a8f16598e6a40a09b6c6186236a2029373f3882bef39c368ef80d621af62502",
            ml_dsa_leaf: "745c286c9acbc7dcb883728b7511fe9ac2212afca2892ce71b659d0fd4c7cafe",
            slh_dsa_leaf: "7ea07b1da59389c0e8b55c14adbc649caf30fdb49d1486e3b2e0eede2c5ad7f9",
            root: "0de33c711b4b30c6bdfb0fc44fd7ea182c9396e438d748ad7a5353aceefdbacb",
        },
        Vector {
            network: Network::Mainnet,
            account: 0,
            ids: (CONTACT, OWN),
            index: 0,
            ml_dsa_public_key_sha256:
                "a92834e53c351af099701f68350299d8b59738bef044d0a7bd2be4888fa4a5c6",
            slh_dsa_public_key: "0be62d32e2f39c53e3a8a5c3a3356d5360c2b14fe8b89ccc99ac305e77662af6",
            ml_dsa_leaf: "c09f37b059e66850171b45a3600a09e5c0b4ed522f96a16492d24e3555c81fe9",
            slh_dsa_leaf: "eb0cd0a5a0ee4ce3b30be3f8800ffd6837ad1c347979aebedab0712d330df3ce",
            root: "fb80c86a2c6092af8729e97130554c3f40176e758c3d74c9bd0d08fa3de924c9",
        },
        Vector {
            network: Network::Testnet,
            account: 3,
            ids: (OWN, CONTACT),
            index: 17,
            ml_dsa_public_key_sha256:
                "62760efb2d95ae58cb67e4fa849e9fc219b19a72103450643f7961f8f7715fb1",
            slh_dsa_public_key: "1ec0bae5bbd0680a58af3858b1d07612e06ae536a3c13d0905c190c6c3b30506",
            ml_dsa_leaf: "f9102cb465c3da822e532bc670643264f79962c015a694ae60a1f405740e6ccd",
            slh_dsa_leaf: "f3a4fc62293d0e6bf9f24c328c2b0376165b25f7ee8383cf0668b84c27cd923c",
            root: "e614ba6cd68438e54e5f154696cfa75501c6d6626b45573bcec27f10acb1e672",
        },
    ];

    #[test]
    fn should_derive_the_addresses_other_programs_derive() {
        let seed = seed();
        for vector in &VECTORS {
            let receiving = Receiving {
                seed: &seed,
                network: vector.network,
                account: vector.account,
                own_id: &vector.ids.0,
                contact_id: &vector.ids.1,
            };
            let index = vector.index;
            let ml_dsa = receiving
                .public_key(HardenedKeyType::MlDsa65, index, |key| {
                    let seed = ml_dsa_65::seed_from_private_key(key)?;
                    Ok(ml_dsa_65::public_key_from_seed(seed))
                })
                .expect("derived");
            let slh_dsa = receiving
                .public_key(HardenedKeyType::SlhDsaSha2128s, index, |key| {
                    let seed = slh_dsa_sha2_128s::seed_from_private_key(key)?;
                    Ok(slh_dsa_sha2_128s::public_key_from_seed(seed))
                })
                .expect("derived");
            let leaves = receiving.leaves(index).expect("derived");
            let got = [
                hex::encode(hash_single(&ml_dsa)),
                hex::encode(slh_dsa),
                hex::encode(leaves[0].to_byte_array()),
                hex::encode(leaves[1].to_byte_array()),
                hex::encode(receiving.root(index).expect("derived")),
            ];
            let expected = [
                vector.ml_dsa_public_key_sha256,
                vector.slh_dsa_public_key,
                vector.ml_dsa_leaf,
                vector.slh_dsa_leaf,
                vector.root,
            ];
            assert_eq!(got, expected, "{} index {index}", vector.network);
        }
    }

    /// The SHA-256 of the 512 bytes a request carries, from the text of dashpay/dips#206, whose
    /// program is another one than that of [`VECTORS`].
    #[test]
    fn should_give_a_request_the_sixteen_addresses_of_its_version() {
        let seed = seed();
        let roots_of = |version| {
            derive_dashpay_address_roots(&seed, Network::Mainnet, 0, &OWN, &CONTACT, version)
                .expect("derived")
        };
        let [first, second] = [roots_of(0), roots_of(1)];
        for (roots, digest) in [
            (
                &first,
                "1518f065c22e09cf51e2ca6ea6825b739f76527acfded092988562a643b8656f",
            ),
            (
                &second,
                "27cec63846648b25c8da582a43c97fde7255debf96843d9f6dced4831382ee3f",
            ),
        ] {
            assert_eq!(hex::encode(hash_single(roots.concat())), digest);
        }
        assert_eq!(hex::encode(first[0]), VECTORS[0].root);
        assert_eq!(hex::encode(first[15]), VECTORS[1].root);
        assert_eq!(hex::encode(second[0]), VECTORS[2].root);
        assert_eq!(hex::encode(roots_of(15)[15]), VECTORS[3].root);
        assert_eq!(roots_of(0), first, "nothing random is in them");
    }

    #[test]
    fn should_refuse_a_version_past_the_last_and_an_account_the_tree_does_not_have() {
        let seed = seed();
        for (account, version) in [(0, 16), (0, u32::MAX), (1 << 31, 0)] {
            derive_dashpay_address_roots(&seed, Network::Mainnet, account, &OWN, &CONTACT, version)
                .expect_err("refused");
        }
    }

    /// The other direction, another contact, another account and another network give other
    /// addresses.
    #[test]
    fn should_give_every_pair_account_and_network_addresses_of_their_own() {
        let seed = seed();
        let other = Identifier::new([0x33; 32]);
        let first_root = |network, account, own_id, contact_id| {
            Receiving {
                seed: &seed,
                network,
                account,
                own_id,
                contact_id,
            }
            .root(0)
            .expect("derived")
        };
        let roots = std::collections::BTreeSet::from([
            first_root(Network::Mainnet, 0, &OWN, &CONTACT),
            first_root(Network::Mainnet, 0, &CONTACT, &OWN),
            first_root(Network::Mainnet, 0, &OWN, &other),
            first_root(Network::Mainnet, 1, &OWN, &CONTACT),
            first_root(Network::Testnet, 0, &OWN, &CONTACT),
        ]);
        assert_eq!(roots.len(), 5);
        assert_eq!(
            first_root(Network::Devnet, 0, &OWN, &CONTACT),
            first_root(Network::Testnet, 0, &OWN, &CONTACT),
            "every network but mainnet has testnet's coin type"
        );
    }
}
