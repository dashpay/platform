//! Finding the identity registered at one of a wallet's identity indices: the hashes its
//! MASTER key may have, and which of the identities found there the wallet holds.
//!
//! Which MASTER keys an index is looked up by, and when an index counts as empty, is the
//! SDK's rule (`dash_sdk::platform::identity_keys`), which the JavaScript SDK's identity
//! search follows too. This module adds what only a wallet has: the lookup of a wallet that
//! holds an extended private key and no seed, and the one identity an index holds in the
//! wallet.

use dash_sdk::platform::identity_keys::{
    master_key_hashes, IdentityFoundByMasterKey, IdentityIndexLookup, MasterKeyHash,
};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::KeyType;
use dpp::prelude::Identifier;
use key_wallet::wallet::Wallet;
use key_wallet::Network;
use zeroize::Zeroizing;

use super::identity_handle::{derive_identity_auth_key_hash, MASTER_KEY_INDEX};
use crate::error::PlatformWalletError;

/// The hashes the identity at `identity_index` of the wallet whose BIP39 seed is `seed` is
/// looked up by, in the SDK's order (`master_key_hashes`): the MASTER key of the type a new
/// identity registers, the secp256k1 MASTER key of DIP-9's BIP32 path, which every identity a
/// wallet registered before protocol version 16 carries, then the MASTER key of each other
/// post-quantum type the seed derives. The order decides which identity a free index takes
/// when several are found at it ([`identity_for_index`]).
pub(super) fn seed_master_key_hashes(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
) -> Result<Vec<MasterKeyHash>, PlatformWalletError> {
    master_key_hashes(seed, network, identity_index).map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!(
            "Failed to derive the master keys at identity index {identity_index}: {e}"
        ))
    })
}

/// What a wallet that holds its keys in memory gives to look one of its identity indices up
/// with, read under the wallet manager's lock.
pub(super) enum ResidentMasterKeys {
    /// The wallet's seed. The hashes are derived from it after the lock is released
    /// ([`Self::into_hashes`]): a post-quantum key pair takes too long to make under it.
    Seed(Zeroizing<[u8; 64]>),
    /// A wallet made from an extended private key has no seed, and the post-quantum keys
    /// derive from the seed only: the hash of its secp256k1 MASTER key alone, the same hash
    /// the SDK gives a wallet with the seed. Such a wallet finds the identities it registered
    /// before protocol version 16 and none registered with a post-quantum MASTER key.
    Bip32Hash(MasterKeyHash),
}

impl ResidentMasterKeys {
    /// What `wallet` gives to look its `identity_index` up with. A wallet that holds no
    /// private key (`WalletType::ExternalSignable`, whose seed lives outside the wallet
    /// manager) is refused: its caller resolves the seed and looks the index up from it.
    pub(super) fn of(
        wallet: &Wallet,
        network: Network,
        identity_index: u32,
    ) -> Result<Self, PlatformWalletError> {
        match wallet.wallet_seed_bytes() {
            Some(seed) => Ok(Self::Seed(seed)),
            None => Ok(Self::Bip32Hash(MasterKeyHash {
                key_type: KeyType::ECDSA_SECP256K1,
                hash: derive_identity_auth_key_hash(
                    wallet,
                    network,
                    identity_index,
                    MASTER_KEY_INDEX,
                )?,
            })),
        }
    }

    /// The hashes `identity_index` is looked up by. Call it without the wallet manager's
    /// lock.
    pub(super) fn into_hashes(
        self,
        network: Network,
        identity_index: u32,
    ) -> Result<Vec<MasterKeyHash>, PlatformWalletError> {
        match self {
            Self::Seed(seed) => seed_master_key_hashes(&seed, network, identity_index),
            Self::Bip32Hash(hash) => Ok(vec![hash]),
        }
    }
}

/// What the wallet does with the identities a lookup found at an identity index.
pub(super) enum IdentityForIndex {
    /// The identity the wallet holds at the index, or takes there.
    Taken(Box<IdentityFoundByMasterKey>),
    /// The index is free, and a lookup asked before the one that found the first identity
    /// went unanswered: it may find another identity, which would be the one the index
    /// takes. Nothing is taken; the index is looked up again.
    Unsettled,
    /// The wallet holds an identity at the index that the lookups did not find. No other
    /// identity replaces it.
    HolderNotFound,
}

/// Chooses, among the identities a lookup found at an identity index (in the order of the
/// hashes that found them), the one the wallet holds there, and names the key types of the
/// MASTER keys that found the others. A wallet holds one identity at an index: its keys are
/// stored and derived by `(identity_index, key_id)`.
///
/// - The index is held (`holder`): the identity that holds it, when it is among those found.
///   No other identity replaces it.
/// - The index is free: the first identity found, once it is known to be the first the index
///   holds (`IdentityIndexLookup::first_found_is_settled`). A lookup that failed must not
///   decide which identity a wallet keeps: the wallet would hold on to that identity when a
///   later scan finds both.
///
/// Every other identity found is left out. That happens only when identities were registered
/// at one index with MASTER keys of different types, which a wallet that looks an index up
/// before it registers there does not do.
///
/// `lookup` must have found an identity.
pub(super) fn identity_for_index(
    lookup: IdentityIndexLookup,
    holder: Option<Identifier>,
) -> (IdentityForIndex, Vec<KeyType>) {
    if holder.is_none() && !lookup.first_found_is_settled() {
        return (IdentityForIndex::Unsettled, Vec::new());
    }
    let mut taken = None;
    let mut left_out = Vec::new();
    for identity in lookup.found {
        if taken.is_none() && holder.is_none_or(|holder| holder == identity.identity.id()) {
            taken = Some(identity);
        } else {
            left_out.push(identity.key_type);
        }
    }
    let choice = match taken {
        Some(taken) => IdentityForIndex::Taken(Box::new(taken)),
        None => IdentityForIndex::HolderNotFound,
    };
    (choice, left_out)
}

/// Logs that identities found at an identity index are not added to the wallet, by the type
/// of the MASTER key that found each. The identities are not named: an event that names two
/// of them and the wallet would record, for whoever reads the log, that they belong together,
/// which the chain does not show.
pub(super) fn warn_of_identities_left_out(
    wallet_id: &[u8; 32],
    identity_index: u32,
    left_out: &[KeyType],
) {
    if left_out.is_empty() {
        return;
    }
    let master_key_types = left_out
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    tracing::warn!(
        wallet_id = %hex::encode(wallet_id),
        identity_index,
        count = left_out.len(),
        master_key_types = %master_key_types,
        "other identities were registered at this identity index with master keys the \
         wallet's seed derives; the wallet holds one identity at an index and does not add \
         them"
    );
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::super::identity_handle::derive_ecdsa_identity_auth_keypair_from_master;
    use super::super::signing_key::tests::CapturingStore;
    use super::seed_master_key_hashes;
    use crate::events::{EventHandler, PlatformEventHandler};
    use crate::{PlatformWallet, PlatformWalletManager};
    use dash_sdk::platform::identity_keys::derive_new_identity_keys;
    use dash_sdk::platform::types::identity::PublicKeyHash;
    use dash_sdk::Sdk;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::BinaryData;
    use dpp::prelude::Identifier;
    use key_wallet::bip32::ExtendedPrivKey;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Network;
    use std::sync::Arc;

    /// Has the mock `sdk` answer the lookups of `identity_index` of the wallet whose seed is
    /// `seed`: the lookup by the MASTER key of a type listed in `registered` with its
    /// identity, every other one with no identity.
    pub(crate) async fn expect_index_lookups(
        sdk: &mut Sdk,
        seed: &[u8; 64],
        network: Network,
        identity_index: u32,
        registered: &[(KeyType, Identity)],
    ) {
        for hash in seed_master_key_hashes(seed, network, identity_index).expect("derives") {
            let answer = registered
                .iter()
                .find(|(key_type, _)| *key_type == hash.key_type)
                .map(|(_, identity)| identity.clone());
            sdk.mock()
                .expect_fetch(PublicKeyHash(hash.hash), answer)
                .await
                .expect("expect the lookup");
        }
    }

    /// Has the mock `sdk` answer one lookup of `identity_index`, the one by the MASTER key of
    /// `key_type`, and leaves the others without an answer, which fails them.
    pub(crate) async fn expect_one_index_lookup(
        sdk: &mut Sdk,
        seed: &[u8; 64],
        network: Network,
        identity_index: u32,
        key_type: KeyType,
        answer: Option<Identity>,
    ) {
        let hash = seed_master_key_hashes(seed, network, identity_index)
            .expect("derives")
            .into_iter()
            .find(|hash| hash.key_type == key_type)
            .expect("the index is looked up by a master key of this type");
        sdk.mock()
            .expect_fetch(PublicKeyHash(hash.hash), answer)
            .await
            .expect("expect the lookup");
    }

    /// The identity a wallet registers at `identity_index` from protocol version 16: the
    /// four ML_DSA_65 keys the SDK derives for a new identity.
    pub(crate) fn post_quantum_identity(
        seed: &[u8; 64],
        network: Network,
        identity_index: u32,
        id: u8,
    ) -> Identity {
        let keys = derive_new_identity_keys(seed, network, identity_index).expect("derives");
        Identity::V0(IdentityV0 {
            id: Identifier::from([id; 32]),
            public_keys: keys
                .into_iter()
                .map(|key| (key.public_key.id(), key.public_key))
                .collect(),
            balance: 1_000_000,
            revision: 0,
        })
    }

    /// The identity a wallet registered at `identity_index` before protocol version 16: a
    /// secp256k1 MASTER key at key 0 of DIP-9's BIP32 path.
    pub(crate) fn bip32_identity(
        seed: &[u8; 64],
        network: Network,
        identity_index: u32,
        id: u8,
    ) -> Identity {
        let master = ExtendedPrivKey::new_master(network, seed).expect("a master key");
        let derived =
            derive_ecdsa_identity_auth_keypair_from_master(&master, network, identity_index, 0)
                .expect("derives");
        let key: IdentityPublicKey = IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::MASTER,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: BinaryData::new(derived.public_key.to_vec()),
            disabled_at: None,
        }
        .into();
        Identity::V0(IdentityV0 {
            id: Identifier::from([id; 32]),
            public_keys: [(key.id(), key)].into(),
            balance: 1_000_000,
            revision: 0,
        })
    }

    /// A wallet restored from `seed` that holds no identity yet, over `sdk`, with the store
    /// its changesets go to (emptied of the wallet's creation).
    pub(crate) async fn restored_wallet(
        sdk: Sdk,
        seed: &[u8; 64],
        network: Network,
    ) -> (Arc<PlatformWallet>, Arc<CapturingStore>) {
        struct Events;
        impl EventHandler for Events {}
        impl PlatformEventHandler for Events {}

        let store = Arc::new(CapturingStore::default());
        let manager = PlatformWalletManager::new(Arc::new(sdk), store.clone(), Arc::new(Events));
        let wallet = manager
            .create_wallet_from_seed_bytes(
                network,
                seed,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("a wallet from the seed");
        store.take();
        (wallet, store)
    }
}

#[cfg(test)]
mod tests {
    use super::super::identity_handle::derive_identity_auth_key_hash_from_master;
    use super::*;
    use dash_sdk::platform::identity_keys::master_key_types;
    use dash_sdk::platform::proto::ResponseMetadata;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::Identity;
    use key_wallet::bip32::ExtendedPrivKey;
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;

    const TEST_MNEMONIC: &str =
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    fn test_seed() -> Zeroizing<[u8; 64]> {
        Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("")
    }

    fn mnemonic_wallet(network: Network) -> Wallet {
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid mnemonic");
        Wallet::from_mnemonic(mnemonic, network, WalletAccountCreationOptions::None)
            .expect("a mnemonic wallet")
    }

    fn found(key_type: KeyType, id: u8) -> IdentityFoundByMasterKey {
        IdentityFoundByMasterKey {
            key_type,
            identity: Identity::V0(IdentityV0 {
                id: Identifier::from([id; 32]),
                public_keys: Default::default(),
                balance: 0,
                revision: 0,
            }),
            metadata: ResponseMetadata::default(),
        }
    }

    /// A lookup that found `found`, with every hash answered.
    fn answered(found: Vec<IdentityFoundByMasterKey>) -> IdentityIndexLookup {
        IdentityIndexLookup {
            found,
            unanswered: Vec::new(),
            unanswered_before_first_found: 0,
        }
    }

    fn taken_id(choice: &IdentityForIndex) -> Option<Identifier> {
        match choice {
            IdentityForIndex::Taken(taken) => Some(taken.identity.id()),
            IdentityForIndex::Unsettled | IdentityForIndex::HolderNotFound => None,
        }
    }

    /// An index is looked up by the SDK's hashes, in its order, and the secp256k1 hash among
    /// them is the one the wallet's registration derives: the wallet keeps finding the
    /// identities it registered before protocol version 16.
    #[test]
    fn should_look_an_index_up_by_the_sdks_hashes_with_the_wallets_secp256k1_one() {
        for network in [Network::Mainnet, Network::Testnet] {
            let seed = test_seed();
            let hashes = seed_master_key_hashes(&seed, network, 3).expect("derives");
            assert_eq!(
                hashes.iter().map(|hash| hash.key_type).collect::<Vec<_>>(),
                master_key_types().expect("the SDK's rule")
            );
            assert_eq!(hashes[1].key_type, KeyType::ECDSA_SECP256K1);

            let master = ExtendedPrivKey::new_master(network, &*seed).expect("a master key");
            assert_eq!(
                hashes[1].hash,
                derive_identity_auth_key_hash_from_master(&master, network, 3, MASTER_KEY_INDEX)
                    .expect("derives"),
                "{network}"
            );
        }
    }

    /// A wallet that holds its seed looks an index up by the hashes the seed gives, so the
    /// entry points that take the wallet and those that take the seed find the same
    /// identities.
    #[test]
    fn should_give_a_resident_wallet_with_a_seed_the_hashes_of_its_seed() {
        let network = Network::Testnet;
        let resident = ResidentMasterKeys::of(&mnemonic_wallet(network), network, 2)
            .expect("a wallet with a seed");
        assert!(matches!(resident, ResidentMasterKeys::Seed(_)));
        assert_eq!(
            resident.into_hashes(network, 2).expect("derives"),
            seed_master_key_hashes(&test_seed(), network, 2).expect("derives")
        );
    }

    /// A wallet made from an extended private key has no seed: it looks an index up by its
    /// secp256k1 MASTER key alone, the same hash a wallet with the seed asks for.
    #[test]
    fn should_give_a_wallet_without_a_seed_its_bip32_master_key_hash_alone() {
        let network = Network::Testnet;
        let master = ExtendedPrivKey::new_master(network, &*test_seed()).expect("a master key");
        let wallet = Wallet::from_extended_key(master, WalletAccountCreationOptions::None)
            .expect("an extended private key wallet");
        assert!(wallet.wallet_seed_bytes().is_none());

        let hashes = ResidentMasterKeys::of(&wallet, network, 2)
            .expect("the wallet derives its secp256k1 keys")
            .into_hashes(network, 2)
            .expect("no derivation left");
        let from_seed = seed_master_key_hashes(&test_seed(), network, 2).expect("derives");
        assert_eq!(
            hashes,
            from_seed
                .into_iter()
                .filter(|hash| hash.key_type == KeyType::ECDSA_SECP256K1)
                .collect::<Vec<_>>()
        );
        assert_eq!(hashes.len(), 1);
    }

    /// A wallet whose seed lives outside the wallet manager gives nothing to look an index up
    /// with; the seed its caller resolves does.
    #[test]
    fn should_refuse_a_wallet_that_holds_no_private_key() {
        let network = Network::Testnet;
        let mut external = mnemonic_wallet(network);
        external.downgrade_to_external_signable();
        let error = ResidentMasterKeys::of(&external, network, 0)
            .map(|_| ())
            .expect_err("no private key to derive from");
        assert!(
            error
                .to_string()
                .contains("External signable wallet has no private key"),
            "{error}"
        );
        assert!(seed_master_key_hashes(&test_seed(), network, 0).is_ok());
    }

    /// A free index takes the first identity found; the others are left out.
    #[test]
    fn should_take_the_first_identity_found_at_a_free_index() {
        let (choice, left_out) = identity_for_index(
            answered(vec![
                found(KeyType::ML_DSA_65, 1),
                found(KeyType::ECDSA_SECP256K1, 2),
            ]),
            None,
        );
        assert_eq!(taken_id(&choice), Some(Identifier::from([1; 32])));
        assert_eq!(left_out, vec![KeyType::ECDSA_SECP256K1]);
    }

    /// A free index takes no identity while a lookup asked before the one that found it went
    /// unanswered: that lookup may find the identity the index would take. A lookup asked
    /// after it does not matter.
    #[test]
    fn should_not_take_an_identity_at_a_free_index_after_an_unanswered_lookup() {
        let unanswered = || {
            (
                KeyType::ML_DSA_65,
                dash_sdk::Error::Generic("no answer".to_string()),
            )
        };
        let (choice, left_out) = identity_for_index(
            IdentityIndexLookup {
                found: vec![found(KeyType::ECDSA_SECP256K1, 2)],
                unanswered: vec![unanswered()],
                unanswered_before_first_found: 1,
            },
            None,
        );
        assert!(matches!(choice, IdentityForIndex::Unsettled));
        assert!(left_out.is_empty());

        let (choice, _) = identity_for_index(
            IdentityIndexLookup {
                found: vec![found(KeyType::ML_DSA_65, 1)],
                unanswered: vec![unanswered()],
                unanswered_before_first_found: 0,
            },
            None,
        );
        assert_eq!(taken_id(&choice), Some(Identifier::from([1; 32])));
    }

    /// An index the wallet holds keeps its identity, whatever the order it was found in and
    /// whatever went unanswered, and takes no other identity when its own was not found.
    #[test]
    fn should_keep_the_identity_that_holds_the_index() {
        let holder = Identifier::from([2; 32]);
        let (choice, left_out) = identity_for_index(
            IdentityIndexLookup {
                found: vec![
                    found(KeyType::ECDSA_SECP256K1, 2),
                    found(KeyType::ML_DSA_44, 1),
                ],
                unanswered: vec![(
                    KeyType::ML_DSA_65,
                    dash_sdk::Error::Generic("no answer".to_string()),
                )],
                unanswered_before_first_found: 1,
            },
            Some(holder),
        );
        assert_eq!(taken_id(&choice), Some(holder));
        assert_eq!(left_out, vec![KeyType::ML_DSA_44]);

        let (choice, left_out) =
            identity_for_index(answered(vec![found(KeyType::ML_DSA_65, 1)]), Some(holder));
        assert!(matches!(choice, IdentityForIndex::HolderNotFound));
        assert_eq!(left_out, vec![KeyType::ML_DSA_65]);
    }
}
