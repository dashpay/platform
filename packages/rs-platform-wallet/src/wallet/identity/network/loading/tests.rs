use super::super::identity_handle::{
    derive_ecdsa_identity_auth_keypair_from_master, derive_identity_auth_key_hash,
    derive_identity_auth_key_hash_from_master, MASTER_KEY_INDEX,
};
use super::super::signing_key::tests::CapturingStore;
use super::{derive_load_probe_hash, ResolvedLoadKeyHashSource};
use crate::changeset::IdentityKeyDerivationIndices;
use crate::events::{EventHandler, PlatformEventHandler};
use crate::PlatformWalletManager;
use dash_sdk::platform::types::identity::PublicKeyHash;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use key_wallet::bip32::ExtendedPrivKey;
use key_wallet::mnemonic::Mnemonic;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::Wallet;
use key_wallet::Network;
use std::sync::Arc;

/// English BIP-39 test vector (all-zero entropy). Same fixture the
/// FFI-side derive tests and the `identity_handle` tests use, so the
/// derivations here can be cross-checked against those if a
/// regression ever appears on one side only.
const TEST_MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

/// Build a key-resident `WalletType::Mnemonic` wallet on `network`
/// from [`TEST_MNEMONIC`]. `WalletAccountCreationOptions::None`
/// skips the BLS/EdDSA provider accounts the identity-auth derive
/// never touches — it walks the master xpriv, not the per-account
/// collection, so no accounts are needed.
fn mnemonic_wallet(network: Network) -> Wallet {
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
    Wallet::from_mnemonic(mnemonic, network, WalletAccountCreationOptions::None)
        .expect("from_mnemonic should build a Mnemonic wallet")
}

/// The BIP-32 master node for [`TEST_MNEMONIC`] on `network` — the
/// same node `derive_extended_private_key` reconstructs internally.
fn master_for(network: Network) -> ExtendedPrivKey {
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
    let seed = mnemonic.to_seed("");
    ExtendedPrivKey::new_master(network, &*seed).unwrap()
}

#[test]
fn load_probe_master_matches_resident_across_networks_and_indices() {
    for network in [Network::Mainnet, Network::Testnet] {
        let wallet = mnemonic_wallet(network);
        let master = master_for(network);

        for identity_index in 0..6u32 {
            let resident = derive_load_probe_hash(
                ResolvedLoadKeyHashSource::ResidentWallet(&wallet),
                network,
                identity_index,
            )
            .expect("resident-wallet load probe should succeed for a Mnemonic wallet");

            let from_master = derive_load_probe_hash(
                ResolvedLoadKeyHashSource::Master(&master),
                network,
                identity_index,
            )
            .expect("master load probe should succeed");

            assert_eq!(
                resident, from_master,
                "master-based load probe must equal resident-wallet probe \
                 (network={network:?}, identity_index={identity_index})"
            );

            // And both must equal the slot `MASTER_KEY_INDEX` the
            // discovery scan probes — pinning that loading and
            // discovery target the same key.
            let direct =
                derive_identity_auth_key_hash(&wallet, network, identity_index, MASTER_KEY_INDEX)
                    .expect("direct resident derive at MASTER_KEY_INDEX");
            assert_eq!(
                resident, direct,
                "load probe must target MASTER_KEY_INDEX \
                 (network={network:?}, identity_index={identity_index})"
            );
        }
    }
}

#[test]
fn external_signable_load_probe_errors_but_master_succeeds() {
    for network in [Network::Mainnet, Network::Testnet] {
        let master = master_for(network);

        for identity_index in 0..3u32 {
            // Reference hash from a key-resident wallet at the
            // probed slot.
            let resident_wallet = mnemonic_wallet(network);
            let expected = derive_load_probe_hash(
                ResolvedLoadKeyHashSource::ResidentWallet(&resident_wallet),
                network,
                identity_index,
            )
            .expect("resident-wallet load probe should succeed");

            // Downgrade a clone to ExternalSignable: same wallet id,
            // but the key material is dropped — exactly the iOS
            // Keychain-backed shape loaded into the in-process
            // `WalletManager`.
            let mut external = mnemonic_wallet(network);
            external.downgrade_to_external_signable();

            let err = derive_load_probe_hash(
                ResolvedLoadKeyHashSource::ResidentWallet(&external),
                network,
                identity_index,
            )
            .expect_err("ExternalSignable wallet has no resident key — probe must error");
            let msg = err.to_string();
            assert!(
                msg.contains("External signable wallet has no private key"),
                "error should be the External-signable no-private-key failure, got: {msg}"
            );

            // The master-based load probe succeeds for the same slot
            // and matches the key-resident reference hash — this is
            // the loading fix.
            let from_master = derive_load_probe_hash(
                ResolvedLoadKeyHashSource::Master(&master),
                network,
                identity_index,
            )
            .expect("master load probe must succeed where the resident probe failed");
            assert_eq!(
                from_master, expected,
                "master load probe on an ExternalSignable wallet must reproduce the \
                 key-resident hash for the same slot \
                 (network={network:?}, identity_index={identity_index})"
            );

            // Sanity: the master load probe is byte-identical to the
            // `_from_master` helper the discovery scan uses at the
            // same slot — loading and discovery never drift.
            let discovery_hash = derive_identity_auth_key_hash_from_master(
                &master,
                network,
                identity_index,
                MASTER_KEY_INDEX,
            )
            .expect("discovery-shaped master hash should succeed");
            assert_eq!(from_master, discovery_hash);
        }
    }
}

#[tokio::test]
async fn should_store_a_newly_loaded_identity_with_its_keys_in_one_changeset() {
    struct Events;
    impl EventHandler for Events {}
    impl PlatformEventHandler for Events {}

    const SEED: [u8; 64] = [7; 64];
    let network = Network::Testnet;
    let master = ExtendedPrivKey::new_master(network, &SEED).unwrap();
    let identity_id = Identifier::from([0x5A; 32]);
    // Registered at index 0 the way registration does it: MASTER, HIGH
    // and CRITICAL auth keys at key ids 0..=2, all from the seed.
    let levels = [
        SecurityLevel::MASTER,
        SecurityLevel::HIGH,
        SecurityLevel::CRITICAL,
    ];
    let public_keys = (0u32..)
        .zip(levels)
        .map(|(key_id, security_level)| {
            let derived =
                derive_ecdsa_identity_auth_keypair_from_master(&master, network, 0, key_id)
                    .unwrap();
            let key: IdentityPublicKey = IdentityPublicKeyV0 {
                id: key_id,
                purpose: Purpose::AUTHENTICATION,
                security_level,
                contract_bounds: None,
                key_type: KeyType::ECDSA_SECP256K1,
                read_only: false,
                data: BinaryData::new(derived.public_key.to_vec()),
                disabled_at: None,
            }
            .into();
            (key_id, key)
        })
        .collect();
    let on_chain = Identity::V0(IdentityV0 {
        id: identity_id,
        public_keys,
        balance: 1_000_000,
        revision: 1,
    });

    let mut sdk = dash_sdk::Sdk::new_mock();
    let probe =
        derive_load_probe_hash(ResolvedLoadKeyHashSource::Master(&master), network, 0).unwrap();
    sdk.mock()
        .expect_fetch(PublicKeyHash(probe), Some(on_chain))
        .await
        .unwrap();
    let store = Arc::new(CapturingStore::default());
    let manager = PlatformWalletManager::new(Arc::new(sdk), store.clone(), Arc::new(Events));
    let wallet = manager.seeded_wallet(network, &SEED).await;
    let wallet_id = wallet.wallet_id();
    store.take();

    wallet
        .identity()
        .load_identity_by_index_from_master(0, &master)
        .await
        .unwrap()
        .expect("the identity at index 0 is found");

    let stored = store.take();
    let identity_changesets: Vec<_> = stored
        .iter()
        .filter(|changeset| changeset.identities.is_some() || changeset.identity_keys.is_some())
        .collect();
    assert_eq!(
        identity_changesets.len(),
        1,
        "the identity and its keys go out together: {identity_changesets:?}"
    );
    let changeset = identity_changesets[0];
    assert!(changeset
        .identities
        .as_ref()
        .is_some_and(|identities| identities.identities.contains_key(&identity_id)));
    let upserts = &changeset.identity_keys.as_ref().unwrap().upserts;
    assert_eq!(upserts.len(), 3);
    for key_id in 0..3 {
        let row = &upserts[&(identity_id, key_id)];
        assert_eq!(row.wallet_id, Some(wallet_id));
        assert_eq!(
            row.derivation_indices,
            Some(IdentityKeyDerivationIndices {
                identity_index: 0,
                key_index: key_id,
            }),
            "key {key_id} carries its breadcrumb"
        );
    }
}
