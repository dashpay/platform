//! Finding the identity registered at a wallet's identity index by its MASTER key hashes.

use dash_sdk::platform::identity_keys::{
    master_key_hashes, IdentityFoundByMasterKey, MasterKeyHash,
};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::KeyType;
use dpp::prelude::Identifier;
use key_wallet::wallet::Wallet;
use key_wallet::Network;
use zeroize::Zeroizing;

use super::identity_handle::{derive_identity_auth_key_hash, MASTER_KEY_INDEX};
use crate::error::PlatformWalletError;

/// Master key hashes to look up `identity_index` under, in SDK preference order.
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

/// Key material extracted under the wallet lock for looking up an identity index outside it.
pub(super) enum ResidentMasterKeys {
    /// Seed bytes; hashes are derived outside the lock to avoid holding it during PQ keygen.
    Seed(Zeroizing<[u8; 64]>),
    /// Extended-private-key-only wallet: secp256k1 MASTER hash alone.
    Bip32Hash(MasterKeyHash),
}

impl ResidentMasterKeys {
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

pub(super) enum IdentityForIndex {
    Taken(Box<IdentityFoundByMasterKey>),
    HolderNotFound,
}

/// Pick the single identity for an index (keeping `holder` if set, otherwise taking the first
/// found) and return the master key types of any identities left out.
pub(super) fn identity_for_index(
    found: Vec<IdentityFoundByMasterKey>,
    holder: Option<Identifier>,
) -> (IdentityForIndex, Vec<KeyType>) {
    let mut taken = None;
    let mut left_out = Vec::new();
    for identity in found {
        if taken.is_none() && holder.is_none_or(|h| h == identity.identity.id()) {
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

/// Log omitted identities by master key type without logging identity IDs (avoids linking them).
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
    use std::sync::Arc;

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

    use super::super::identity_handle::derive_ecdsa_identity_auth_keypair_from_master;
    use super::super::signing_key::tests::CapturingStore;
    use super::seed_master_key_hashes;
    use crate::test_support::doubles::NoopEventHandler;
    use crate::{PlatformWallet, PlatformWalletManager};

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
                .find(|(kt, _)| *kt == hash.key_type)
                .map(|(_, id)| id.clone());
            sdk.mock()
                .expect_fetch(PublicKeyHash(hash.hash), answer)
                .await
                .expect("expect lookup");
        }
    }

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
            .find(|h| h.key_type == key_type)
            .expect("master key type");
        sdk.mock()
            .expect_fetch(PublicKeyHash(hash.hash), answer)
            .await
            .expect("expect lookup");
    }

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
                .map(|k| (k.public_key.id(), k.public_key))
                .collect(),
            balance: 1_000_000,
            revision: 0,
        })
    }

    pub(crate) fn bip32_identity(
        seed: &[u8; 64],
        network: Network,
        identity_index: u32,
        id: u8,
    ) -> Identity {
        let master = ExtendedPrivKey::new_master(network, seed).expect("master key");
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

    pub(crate) async fn restored_wallet(
        sdk: Sdk,
        seed: &[u8; 64],
        network: Network,
    ) -> (Arc<PlatformWallet>, Arc<CapturingStore>) {
        let store = Arc::new(CapturingStore::default());
        let manager =
            PlatformWalletManager::new(Arc::new(sdk), store.clone(), Arc::new(NoopEventHandler));
        let wallet = manager
            .create_wallet_from_seed_bytes(
                network,
                seed,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("wallet from seed");
        store.take();
        (wallet, store)
    }
}

#[cfg(test)]
mod tests {
    use dash_sdk::platform::identity_keys::master_key_types;
    use dash_sdk::platform::proto::ResponseMetadata;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::Identity;
    use key_wallet::bip32::ExtendedPrivKey;
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;

    use super::super::identity_handle::derive_identity_auth_key_hash_from_master;
    use super::*;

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
            .expect("mnemonic wallet")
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

    fn taken_id(choice: &IdentityForIndex) -> Option<Identifier> {
        match choice {
            IdentityForIndex::Taken(taken) => Some(taken.identity.id()),
            IdentityForIndex::HolderNotFound => None,
        }
    }

    #[test]
    fn should_look_an_index_up_by_the_sdks_hashes_with_the_wallets_secp256k1_one() {
        for network in [Network::Mainnet, Network::Testnet] {
            let seed = test_seed();
            let hashes = seed_master_key_hashes(&seed, network, 3).expect("derives");
            assert_eq!(
                hashes.iter().map(|h| h.key_type).collect::<Vec<_>>(),
                master_key_types().expect("SDK rule")
            );
            assert_eq!(hashes[1].key_type, KeyType::ECDSA_SECP256K1);
            let master = ExtendedPrivKey::new_master(network, &*seed).expect("master key");
            assert_eq!(
                hashes[1].hash,
                derive_identity_auth_key_hash_from_master(&master, network, 3, MASTER_KEY_INDEX)
                    .expect("derives"),
                "{network}"
            );
        }
    }

    #[test]
    fn should_give_a_resident_wallet_with_a_seed_the_hashes_of_its_seed() {
        let network = Network::Testnet;
        let resident = ResidentMasterKeys::of(&mnemonic_wallet(network), network, 2)
            .expect("wallet with seed");
        assert!(matches!(resident, ResidentMasterKeys::Seed(_)));
        assert_eq!(
            resident.into_hashes(network, 2).expect("derives"),
            seed_master_key_hashes(&test_seed(), network, 2).expect("derives")
        );
    }

    #[test]
    fn should_give_a_wallet_without_a_seed_its_bip32_master_key_hash_alone() {
        let network = Network::Testnet;
        let master = ExtendedPrivKey::new_master(network, &*test_seed()).expect("master key");
        let wallet = Wallet::from_extended_key(master, WalletAccountCreationOptions::None)
            .expect("ext wallet");
        assert!(wallet.wallet_seed_bytes().is_none());

        let hashes = ResidentMasterKeys::of(&wallet, network, 2)
            .expect("derives secp256k1")
            .into_hashes(network, 2)
            .expect("no derivation left");
        let from_seed: Vec<_> = seed_master_key_hashes(&test_seed(), network, 2)
            .expect("derives")
            .into_iter()
            .filter(|h| h.key_type == KeyType::ECDSA_SECP256K1)
            .collect();
        assert_eq!(hashes, from_seed);
        assert_eq!(hashes.len(), 1);
    }

    #[test]
    fn should_refuse_a_wallet_that_holds_no_private_key() {
        let network = Network::Testnet;
        let mut external = mnemonic_wallet(network);
        external.downgrade_to_external_signable();
        let error = ResidentMasterKeys::of(&external, network, 0)
            .map(|_| ())
            .expect_err("no private key");
        assert!(
            error
                .to_string()
                .contains("External signable wallet has no private key"),
            "{error}"
        );
        assert!(seed_master_key_hashes(&test_seed(), network, 0).is_ok());
    }

    #[test]
    fn should_take_the_first_identity_found_at_a_free_index() {
        let (choice, left_out) = identity_for_index(
            vec![
                found(KeyType::ML_DSA_65, 1),
                found(KeyType::ECDSA_SECP256K1, 2),
            ],
            None,
        );
        assert_eq!(taken_id(&choice), Some(Identifier::from([1; 32])));
        assert_eq!(left_out, vec![KeyType::ECDSA_SECP256K1]);
    }

    #[test]
    fn should_keep_the_identity_that_holds_the_index() {
        let holder = Identifier::from([2; 32]);
        let (choice, left_out) = identity_for_index(
            vec![
                found(KeyType::ML_DSA_65, 1),
                found(KeyType::ECDSA_SECP256K1, 2),
            ],
            Some(holder),
        );
        assert_eq!(taken_id(&choice), Some(holder));
        assert_eq!(left_out, vec![KeyType::ML_DSA_65]);

        let (choice, left_out) =
            identity_for_index(vec![found(KeyType::ML_DSA_65, 1)], Some(holder));
        assert!(matches!(choice, IdentityForIndex::HolderNotFound));
        assert_eq!(left_out, vec![KeyType::ML_DSA_65]);
    }
}
