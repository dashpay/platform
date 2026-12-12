//! Create and seal entries of any private document type (protocol version 15).

use std::collections::BTreeMap;

use dash_sdk::platform::private_document_seal::{
    private_document_recipient_keys, private_document_sender_key, PrivateDocumentEntryRequest,
    PrivateDocumentSenderAuth,
};
use dash_sdk::platform::Fetch;
use dash_sdk::Sdk;
use dpp::dashcore::key::rand::rngs::StdRng;
use dpp::dashcore::key::rand::{RngCore, SeedableRng};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::data_contract::DataContract;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Identity, KeyID, Purpose};
use dpp::platform_value::{BinaryData, Value};
use dpp::prelude::Identifier;
use dpp::shielded::compute_private_document_create_from_shielded_pool_fee;
use dpp::version::PlatformVersion;
use key_wallet::bip32::{DerivationPath, KeyDerivationType};
use secp256k1::PublicKey;
use zeroize::Zeroizing;

use super::document::document_properties_from_json;
use super::{identity_auth_derivation_path_for_type, ContactCryptoProvider, IdentityWallet};
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;

/// Default Orchard action count for previewing private document creation fees.
pub const PRIVATE_DOCUMENT_CREATE_FEE_PREVIEW_ACTIONS: usize = 2;

/// Input describing a new private document entry to seal and append.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewPrivateDocumentEntry {
    pub data_contract_id: Identifier,
    pub document_type_name: String,
    pub sender_identity_id: Identifier,
    pub recipient_identity_id: Identifier,
    pub recipient_key_id: KeyID,
    pub auth: PrivateDocumentSenderAuth,
    pub properties_json: String,
}

/// Sealed private document entry ready to append to its type's store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SealedPrivateDocumentEntry {
    pub entry: BinaryData,
    pub commitment: [u8; 32],
    pub sender_key_id: KeyID,
}

/// Metadata returned when a private document entry is created.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrivateDocumentEntryCreated {
    pub commitment: [u8; 32],
    pub sender_key_id: KeyID,
}

/// Recipient identity key eligible to seal a private document entry to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrivateDocumentRecipientKey {
    pub key_id: KeyID,
    pub purpose: Purpose,
}

/// Fetch `identity_id` and return its enabled `ECDSA_SECP256K1` `DECRYPTION`/`ENCRYPTION` keys.
pub async fn private_document_recipient_key_choices(
    sdk: &Sdk,
    identity_id: Identifier,
) -> Result<Vec<PrivateDocumentRecipientKey>, PlatformWalletError> {
    let identity = Identity::fetch(sdk, identity_id)
        .await?
        .ok_or(PlatformWalletError::IdentityNotFound(identity_id))?;
    Ok(recipient_key_choices(&identity))
}

fn recipient_key_choices(identity: &Identity) -> Vec<PrivateDocumentRecipientKey> {
    private_document_recipient_keys(identity)
        .into_iter()
        .map(|key| PrivateDocumentRecipientKey {
            key_id: key.id(),
            purpose: key.purpose(),
        })
        .collect()
}

/// Fetch `data_contract_id` and estimate the minimum shielded fee for `entry_count` entries.
pub async fn private_document_create_fee(
    sdk: &Sdk,
    data_contract_id: Identifier,
    document_type_name: &str,
    entry_count: usize,
) -> Result<Credits, PlatformWalletError> {
    let contract = sdk
        .fetch_private_document_contract(data_contract_id, document_type_name)
        .await?;
    private_document_create_fee_for(&contract, document_type_name, entry_count, sdk.version())
}

/// Compute the minimum shielded fee for `entry_count` entries of `document_type_name` on `contract`.
pub fn private_document_create_fee_for(
    contract: &DataContract,
    document_type_name: &str,
    entry_count: usize,
    platform_version: &PlatformVersion,
) -> Result<Credits, PlatformWalletError> {
    let entry_size = private_entry_size(contract, document_type_name)?;
    let Some(max_entries) = platform_version
        .system_limits
        .max_private_document_entries_per_transition
    else {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "protocol version {} has no private document types",
            platform_version.protocol_version
        )));
    };
    if entry_count == 0 || entry_count > usize::from(max_entries) {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "a private document create appends 1 to {max_entries} entries, not {entry_count}"
        )));
    }
    Ok(compute_private_document_create_from_shielded_pool_fee(
        PRIVATE_DOCUMENT_CREATE_FEE_PREVIEW_ACTIONS,
        entry_count,
        entry_size,
        platform_version,
    )
    .map_err(dash_sdk::Error::Protocol)?)
}

fn private_entry_size(
    contract: &DataContract,
    document_type_name: &str,
) -> Result<u32, PlatformWalletError> {
    let document_type = contract
        .document_type_for_name(document_type_name)
        .map_err(|error| {
            PlatformWalletError::InvalidParameter(format!(
                "the contract {} has no document type \"{document_type_name}\": {error}",
                contract.id()
            ))
        })?;
    document_type
        .private_document()
        .map(|config| config.entry_size())
        .ok_or_else(|| {
            PlatformWalletError::InvalidParameter(format!(
                "the document type \"{document_type_name}\" of contract {} is not private",
                contract.id()
            ))
        })
}

struct SenderCandidates {
    identity: Identity,
    keys: Vec<(KeyID, PublicKey, DerivationPath)>,
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    async fn private_document_sender_candidates(
        &self,
        sender_identity_id: &Identifier,
    ) -> Result<SenderCandidates, PlatformWalletError> {
        let wallet_id = self.wallet_id;
        let (identity, identity_index) = self
            .read_wallet_info(|info| -> Result<_, PlatformWalletError> {
                let managed = info
                    .identity_manager
                    .wallet_managed_identities(&wallet_id)
                    .find(|m| m.identity.id() == *sender_identity_id)
                    .ok_or(PlatformWalletError::IdentityNotFound(*sender_identity_id))?;
                Ok((managed.identity.clone(), managed.identity_index))
            })
            .await??;
        let identity_index = identity_index.ok_or_else(|| {
            PlatformWalletError::InvalidParameter(format!(
                "the identity {sender_identity_id} has no HD index in this wallet, so the wallet \
                 derives none of its keys to seal a private document entry with"
            ))
        })?;
        let mut keys = Vec::new();
        for key_id in identity.public_keys().keys() {
            let Ok(public_key) = private_document_sender_key(&identity, *key_id) else {
                continue;
            };
            let Ok(path) = identity_auth_derivation_path_for_type(
                self.sdk.network,
                KeyDerivationType::ECDSA,
                identity_index,
                *key_id,
            ) else {
                continue;
            };
            keys.push((*key_id, public_key, path));
        }
        if keys.is_empty() {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "the identity {sender_identity_id} has no enabled ECDSA_SECP256K1 ENCRYPTION \
                 key, which a private document entry is sealed with; add one to send entries"
            )));
        }
        Ok(SenderCandidates { identity, keys })
    }

    /// Validate `new` against the contract and recipient, verify seed binding, and seal the entry
    /// with the sender's first derived `ECDSA_SECP256K1` `ENCRYPTION` key.
    pub async fn seal_private_document_entry<C>(
        &self,
        crypto: &C,
        new: &NewPrivateDocumentEntry,
    ) -> Result<SealedPrivateDocumentEntry, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        let SenderCandidates {
            identity: sender,
            keys,
        } = self
            .private_document_sender_candidates(&new.sender_identity_id)
            .await?;
        let contract = self
            .sdk
            .fetch_private_document_contract(new.data_contract_id, &new.document_type_name)
            .await?;
        let document_type = contract
            .document_type_for_name(&new.document_type_name)
            .map_err(|error| PlatformWalletError::InvalidParameter(error.to_string()))?;
        let properties: BTreeMap<String, Value> =
            document_properties_from_json(document_type, &new.properties_json).map_err(|err| {
                match err {
                    PlatformWalletError::InvalidIdentityData(msg) => {
                        PlatformWalletError::InvalidParameter(msg)
                    }
                    other => other,
                }
            })?;
        let recipient = Identity::fetch(&self.sdk, new.recipient_identity_id)
            .await?
            .ok_or(PlatformWalletError::IdentityNotFound(
                new.recipient_identity_id,
            ))?;
        let platform_version = self.sdk.version();
        let request = |sender_encryption_key_id| PrivateDocumentEntryRequest {
            contract: &contract,
            document_type_name: &new.document_type_name,
            sender: &sender,
            sender_encryption_key_id,
            auth: new.auth,
            recipient: &recipient,
            recipient_key_id: new.recipient_key_id,
            properties: &properties,
        };
        request(keys[0].0).check(platform_version)?;

        self.verify_seed_binds(crypto).await?;
        let paths: Vec<DerivationPath> = keys.iter().map(|(_, _, p)| p.clone()).collect();
        let derived = crypto.extended_public_keys(&paths).await?;
        let (sender_key_id, _, path) = keys
            .iter()
            .zip(derived.iter())
            .find(|((_, reg, _), d)| reg.serialize()[..] == d.public_key.to_compressed()[..])
            .map(|(k, _)| k)
            .ok_or_else(|| {
                PlatformWalletError::InvalidParameter(format!(
                    "no ENCRYPTION key of the identity {} derives at its identity key slot, \
                     such as one registered by another app: the wallet could not recover \
                     an entry sealed with it",
                    new.sender_identity_id
                ))
            })?;

        let mut esk_seed = Zeroizing::new([0u8; 32]);
        StdRng::try_from_os_rng()
            .map_err(|error| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "the OS RNG failed while sealing a private document entry: {error}"
                ))
            })?
            .fill_bytes(&mut *esk_seed);
        let entry = crypto
            .seal_private_document_entry(
                path,
                &request(*sender_key_id),
                &esk_seed,
                platform_version,
            )
            .await?;
        drop(esk_seed);
        let commitment: [u8; 32] = entry
            .as_slice()
            .get(..32)
            .and_then(|c| c.try_into().ok())
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(
                    "the provider sealed an entry shorter than its commitment".to_string(),
                )
            })?;
        Ok(SealedPrivateDocumentEntry {
            entry,
            commitment,
            sender_key_id: *sender_key_id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wallet::identity::network::private_documents::tests::{
        contract, identity, identity_secret_key, seed, serve_page, wallet, ALICE, ALICE_PHRASE,
        BOB_PHRASE, CONTRACT_ID, DECRYPTION_KEY_ID, ENCRYPTION_KEY_ID, ENTRY_SIZE, TYPE_NAME,
    };
    use crate::wallet::identity::network::{
        ContactInfoOpened, ContactInfoSealed, PrivateDocumentDirection, SeedCryptoProvider,
    };
    use crate::wallet::platform_wallet::PlatformWallet;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{KeyType, SecurityLevel};
    use key_wallet::Network;
    use platform_encryption::{
        PrivateDocumentAuthMode, PrivateDocumentRecipientKeys, PrivateDocumentTarget,
    };

    const BOB: [u8; 32] = [0xB0; 32];

    fn new_entry(auth: PrivateDocumentSenderAuth, text: &str) -> NewPrivateDocumentEntry {
        NewPrivateDocumentEntry {
            data_contract_id: Identifier::from(CONTRACT_ID),
            document_type_name: TYPE_NAME.to_string(),
            sender_identity_id: Identifier::from(ALICE),
            recipient_identity_id: Identifier::from(BOB),
            recipient_key_id: DECRYPTION_KEY_ID,
            auth,
            properties_json: serde_json::json!({ "text": text, "count": 4 }).to_string(),
        }
    }

    async fn serve_bob(wallet: &PlatformWallet, bob: Identity) {
        let mut sdk = (*wallet.identity().sdk).clone();
        sdk.mock()
            .expect_fetch(Identifier::from(BOB), Some(bob))
            .await
            .expect("identity expectation");
    }

    fn alice_crypto() -> SeedCryptoProvider {
        SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet)
    }

    #[tokio::test]
    async fn should_seal_and_refuse_invalid_private_document_entries() {
        let alice = identity(ALICE_PHRASE, ALICE, true);
        let (_m, w) = wallet(ALICE_PHRASE, &alice).await;
        serve_bob(&w, identity(BOB_PHRASE, BOB, true)).await;
        let target = PrivateDocumentTarget {
            contract_id: CONTRACT_ID,
            document_type_name: TYPE_NAME,
        };
        let bob_keys = || {
            PrivateDocumentRecipientKeys::new(&[identity_secret_key(BOB_PHRASE, DECRYPTION_KEY_ID)])
        };

        // DeniableMac entry opens for Bob, verifies Alice's MAC, and recovers as Sent for Alice
        let sealed = w
            .identity()
            .seal_private_document_entry(
                &alice_crypto(),
                &new_entry(PrivateDocumentSenderAuth::DeniableMac, "hello Bob"),
            )
            .await
            .unwrap();
        assert_eq!(
            (
                sealed.entry.len(),
                sealed.sender_key_id,
                &sealed.entry.as_slice()[..32]
            ),
            (ENTRY_SIZE, ENCRYPTION_KEY_ID, sealed.commitment.as_slice())
        );
        let opened = bob_keys()
            .open(sealed.entry.as_slice(), &target, &BOB)
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                opened.auth_mode(),
                opened.sender_identity_id(),
                opened.sender_key_id()
            ),
            (
                PrivateDocumentAuthMode::DeniableMac,
                &ALICE,
                ENCRYPTION_KEY_ID
            )
        );
        bob_keys()
            .verify_sender(
                &opened,
                &PublicKey::from_secret_key(&identity_secret_key(ALICE_PHRASE, ENCRYPTION_KEY_ID)),
            )
            .unwrap();

        serve_page(&w, 0, vec![sealed.entry.to_vec()], 1).await;
        let read = w
            .identity()
            .read_private_document_entries(
                &alice_crypto(),
                Identifier::from(CONTRACT_ID),
                TYPE_NAME,
                None,
                usize::MAX,
            )
            .await
            .unwrap();
        assert_eq!(read.entries.len(), 1);
        let sent = &read.entries[0];
        assert_eq!(
            (
                sent.direction,
                sent.wallet_key_id,
                sent.recipient_identity_id,
                sent.commitment,
                sent.claimed_sender
            ),
            (
                PrivateDocumentDirection::Sent,
                ENCRYPTION_KEY_ID,
                Identifier::from(BOB),
                sealed.commitment,
                Some((Identifier::from(ALICE), ENCRYPTION_KEY_ID))
            )
        );
        assert_eq!(
            sent.properties.as_ref().unwrap().get("text"),
            Some(&Value::Text("hello Bob".into()))
        );

        // Anonymous entry
        let anon = w
            .identity()
            .seal_private_document_entry(
                &alice_crypto(),
                &new_entry(PrivateDocumentSenderAuth::Anonymous, "anonymous"),
            )
            .await
            .unwrap();
        assert_eq!(
            bob_keys()
                .open(anon.entry.as_slice(), &target, &BOB)
                .unwrap()
                .unwrap()
                .auth_mode(),
            PrivateDocumentAuthMode::Anonymous
        );

        // Pre-signer refusals: bare sender, unknown sender, malformed JSON, bad recipient key, schema violation
        let (_m, bare) = wallet(ALICE_PHRASE, &identity(ALICE_PHRASE, ALICE, false)).await;
        assert!(
            matches!(bare.identity().seal_private_document_entry(&alice_crypto(), &new_entry(PrivateDocumentSenderAuth::Anonymous, "hello")).await.unwrap_err(), PlatformWalletError::InvalidParameter(m) if m.contains("no enabled ECDSA_SECP256K1 ENCRYPTION key"))
        );

        let (_m, w_no_bob) = wallet(ALICE_PHRASE, &alice).await;
        let mut unknown = new_entry(PrivateDocumentSenderAuth::Anonymous, "hello");
        unknown.sender_identity_id = Identifier::from(BOB);
        assert!(
            matches!(w_no_bob.identity().seal_private_document_entry(&NoKeys, &unknown).await, Err(PlatformWalletError::IdentityNotFound(id)) if id == Identifier::from(BOB))
        );
        for (props, expected) in [
            ("{\"text\":", "Invalid document properties JSON"),
            ("\"hello\"", "must be a JSON object"),
        ] {
            let mut bad = new_entry(PrivateDocumentSenderAuth::Anonymous, "hello");
            bad.properties_json = props.into();
            assert!(
                matches!(w_no_bob.identity().seal_private_document_entry(&NoKeys, &bad).await.unwrap_err(), PlatformWalletError::InvalidParameter(m) if m.contains(expected))
            );
        }

        let mut signing_key = new_entry(PrivateDocumentSenderAuth::Anonymous, "hello");
        signing_key.recipient_key_id = 0;
        let mut too_short = new_entry(PrivateDocumentSenderAuth::Anonymous, "no");
        too_short.recipient_key_id = ENCRYPTION_KEY_ID;
        let mut not_obj = new_entry(PrivateDocumentSenderAuth::Anonymous, "hello");
        not_obj.properties_json = "[1]".into();
        for (new, expected) in [
            (
                signing_key,
                "not an ECDSA_SECP256K1 DECRYPTION or ENCRYPTION key",
            ),
            (too_short, "the properties do not satisfy \"secret\""),
            (not_obj, "must be a JSON object"),
        ] {
            assert!(
                matches!(w.identity().seal_private_document_entry(&NoKeys, &new).await.unwrap_err(), PlatformWalletError::InvalidParameter(m) if m.contains(expected))
            );
        }
    }

    #[test]
    fn should_filter_recipient_keys_and_preview_create_fees() {
        let mut bob = identity(BOB_PHRASE, BOB, true);
        bob.add_public_key(
            IdentityPublicKeyV0 {
                id: 7,
                purpose: Purpose::DECRYPTION,
                security_level: SecurityLevel::MEDIUM,
                key_type: KeyType::ECDSA_SECP256K1,
                data: BinaryData::new(
                    PublicKey::from_secret_key(&identity_secret_key(BOB_PHRASE, 7))
                        .serialize()
                        .to_vec(),
                ),
                disabled_at: Some(1),
                ..Default::default()
            }
            .into(),
        );
        assert_eq!(
            recipient_key_choices(&bob),
            vec![
                PrivateDocumentRecipientKey {
                    key_id: ENCRYPTION_KEY_ID,
                    purpose: Purpose::ENCRYPTION
                },
                PrivateDocumentRecipientKey {
                    key_id: DECRYPTION_KEY_ID,
                    purpose: Purpose::DECRYPTION
                },
            ]
        );
        assert!(recipient_key_choices(&identity(BOB_PHRASE, BOB, false)).is_empty());

        let (c, pv) = (contract(), PlatformVersion::latest());
        for count in [1, 3, 16] {
            assert_eq!(
                private_document_create_fee_for(&c, TYPE_NAME, count, pv).unwrap(),
                compute_private_document_create_from_shielded_pool_fee(
                    2,
                    count,
                    ENTRY_SIZE as u32,
                    pv
                )
                .unwrap()
            );
        }
        for count in [0, 17] {
            assert!(matches!(
                private_document_create_fee_for(&c, TYPE_NAME, count, pv),
                Err(PlatformWalletError::InvalidParameter(_))
            ));
        }
        assert!(
            matches!(private_document_create_fee_for(&c, "note", 1, pv), Err(PlatformWalletError::InvalidParameter(m)) if m.contains("not private"))
        );
    }

    #[cfg(feature = "shielded")]
    mod create {
        use super::*;
        use crate::test_support::doubles::UnreachableProver;
        use crate::wallet::identity::network::private_documents::tests::wallet_keeping;
        use crate::wallet::shielded::viewing_key_bind_tests::CapturingPersistence;
        use crate::wallet::shielded::{
            FileBackedShieldedStore, NetworkShieldedCoordinator, ShieldedNote, ShieldedStore,
            SubwalletId,
        };
        use crate::PlatformWalletManager;
        use key_wallet::wallet::initialization::WalletAccountCreationOptions;
        use std::path::Path;
        use std::sync::Arc;
        use std::task::Poll;
        use std::time::Duration;
        use tokio::time::{sleep, timeout, Instant};

        const REACHED: Duration = Duration::from_secs(5);

        fn coordinator_at(dir: &Path) -> Arc<NetworkShieldedCoordinator> {
            let db_path = dir.join("tree.sqlite");
            let store = FileBackedShieldedStore::open_path(&db_path, 100).unwrap();
            Arc::new(NetworkShieldedCoordinator::new(
                Arc::new(Sdk::new_mock()),
                Network::Testnet,
                db_path,
                store,
            ))
        }

        async fn create<C: ContactCryptoProvider + Sync>(
            wallet: &PlatformWallet,
            coordinator: &Arc<NetworkShieldedCoordinator>,
            crypto: &C,
            new: &NewPrivateDocumentEntry,
        ) -> Result<PrivateDocumentEntryCreated, PlatformWalletError> {
            wallet
                .create_private_document_entry(
                    coordinator,
                    &seed(ALICE_PHRASE),
                    0,
                    new,
                    crypto,
                    UnreachableProver,
                )
                .await
        }

        async fn records_nothing(
            coordinator: &Arc<NetworkShieldedCoordinator>,
            wallet: &PlatformWallet,
        ) -> bool {
            coordinator
                .store()
                .read()
                .await
                .pending_redrives_for_wallet(wallet.wallet_id())
                .unwrap()
                .is_empty()
        }

        async fn bound_alice(
            dir: &Path,
        ) -> (
            PlatformWalletManager<CapturingPersistence>,
            Arc<PlatformWallet>,
            Arc<NetworkShieldedCoordinator>,
        ) {
            let (manager, wallet) = wallet_keeping(
                Arc::new(CapturingPersistence::default()),
                ALICE_PHRASE,
                &identity(ALICE_PHRASE, ALICE, true),
            )
            .await;
            serve_bob(&wallet, identity(BOB_PHRASE, BOB, true)).await;
            manager
                .configure_shielded(dir.join("tree.sqlite"))
                .await
                .unwrap();
            let coordinator = manager.shielded_coordinator().await.unwrap();
            wallet
                .bind_shielded(&seed(ALICE_PHRASE), &[0], &coordinator)
                .await
                .unwrap();
            (manager, wallet, coordinator)
        }

        #[tokio::test]
        async fn should_refuse_invalid_removed_or_unbound_creates_before_paying() {
            let dir = tempfile::tempdir().unwrap();
            let coordinator = coordinator_at(dir.path());
            let (manager, w) = wallet(ALICE_PHRASE, &identity(ALICE_PHRASE, ALICE, true)).await;
            serve_bob(&w, identity(BOB_PHRASE, BOB, true)).await;

            let mut signing_key = new_entry(PrivateDocumentSenderAuth::Anonymous, "hello");
            signing_key.recipient_key_id = 0;
            let too_short = new_entry(PrivateDocumentSenderAuth::Anonymous, "no");
            let mut not_json = new_entry(PrivateDocumentSenderAuth::Anonymous, "hello");
            not_json.properties_json = "[1]".into();
            for new in [signing_key, too_short, not_json] {
                assert!(matches!(
                    create(&w, &coordinator, &NoKeys, &new).await,
                    Err(PlatformWalletError::InvalidParameter(_))
                ));
            }
            assert!(records_nothing(&coordinator, &w).await);

            assert!(matches!(
                create(
                    &w,
                    &coordinator,
                    &alice_crypto(),
                    &new_entry(PrivateDocumentSenderAuth::DeniableMac, "hello Bob")
                )
                .await,
                Err(PlatformWalletError::ShieldedNotBound)
            ));
            assert!(records_nothing(&coordinator, &w).await);

            let new = new_entry(PrivateDocumentSenderAuth::Anonymous, "hello");
            let wid = w.wallet_id();
            manager.remove_wallet(&wid).await.unwrap();
            assert!(
                matches!(create(&w, &coordinator, &NoKeys, &new).await, Err(PlatformWalletError::WalletRemovedBeforeSend(ref id)) if *id == hex::encode(wid))
            );
            assert_eq!(
                manager
                    .create_wallet_from_seed_bytes(
                        Network::Testnet,
                        &seed(ALICE_PHRASE),
                        WalletAccountCreationOptions::Default,
                        Some(0)
                    )
                    .await
                    .unwrap()
                    .wallet_id(),
                wid
            );
            assert!(matches!(
                create(&w, &coordinator, &NoKeys, &new).await,
                Err(PlatformWalletError::WalletRemovedBeforeSend(_))
            ));
            assert!(records_nothing(&coordinator, &w).await);
        }

        #[tokio::test]
        async fn should_hold_removal_refuse_clear_during_create_or_reservation_and_handle_rebind() {
            // 1. Hold teardown & refuse clear until create returns
            let dir = tempfile::tempdir().unwrap();
            let (_m, wallet, coordinator) = bound_alice(dir.path()).await;
            let keys = wallet.shielded_keys.write().await;
            let running = {
                let (w, c) = (Arc::clone(&wallet), Arc::clone(&coordinator));
                tokio::spawn(async move {
                    create(
                        &w,
                        &c,
                        &alice_crypto(),
                        &new_entry(PrivateDocumentSenderAuth::DeniableMac, "hello Bob"),
                    )
                    .await
                })
            };
            let deadline = Instant::now() + REACHED;
            while !coordinator.has_admitted_operation() {
                assert!(Instant::now() < deadline, "never admitted");
                sleep(Duration::from_millis(5)).await;
            }
            let removal_waits = || async {
                timeout(
                    Duration::from_millis(100),
                    wallet.generation().teardown_guard(),
                )
                .await
                .is_err()
            };
            assert!(removal_waits().await);
            assert!(matches!(
                timeout(REACHED, coordinator.clear()).await.unwrap(),
                Err(PlatformWalletError::ShieldedOperationInProgress)
            ));
            assert!(!running.is_finished() && wallet.shielded_config_lock.try_lock().is_ok());
            drop(keys);
            let returned = timeout(REACHED, running).await.unwrap().unwrap();
            assert!(!matches!(
                returned,
                Err(PlatformWalletError::WalletRemovedBeforeSend(_)
                    | PlatformWalletError::ShieldedNotBound)
            ));
            assert!(!coordinator.has_admitted_operation() && !removal_waits().await);
            coordinator.clear().await.unwrap();

            // 2. Refuse clear while note reserved and release on rollback
            let dir = tempfile::tempdir().unwrap();
            let (_m, wallet, coordinator) = bound_alice(dir.path()).await;
            let id = SubwalletId::new(wallet.wallet_id(), 0);
            let note = ShieldedNote {
                position: 0,
                cmx: [1; 32],
                nullifier: [0x5E; 32],
                block_height: 1,
                is_spent: false,
                value: 1_000_000_000_000,
                note_data: vec![],
            };
            coordinator
                .store()
                .write()
                .await
                .save_note(id, &note)
                .unwrap();
            let (crypto, new) = (
                alice_crypto(),
                new_entry(PrivateDocumentSenderAuth::DeniableMac, "hello Bob"),
            );
            let mut held = coordinator.store().write().await;
            let mut creating = Box::pin(create(&wallet, &coordinator, &crypto, &new));
            let mut steps = 0;
            while !held.get_unspent_notes(id).unwrap().is_empty() {
                steps += 1;
                assert!(steps <= 16, "never reserved note");
                if let Poll::Ready(res) = futures::poll!(&mut creating) {
                    panic!("returned before reservation: {res:?}");
                }
                let mut next = Box::pin(coordinator.store().write());
                assert!(futures::poll!(&mut next).is_pending());
                drop(held);
                if let Poll::Ready(res) = futures::poll!(&mut creating) {
                    panic!("returned before reservation: {res:?}");
                }
                held = timeout(REACHED, next).await.unwrap();
            }
            assert!(
                coordinator.has_admitted_operation()
                    && held.get_unspent_notes(id).unwrap().is_empty()
            );
            assert!(matches!(
                timeout(REACHED, coordinator.clear()).await.unwrap(),
                Err(PlatformWalletError::ShieldedOperationInProgress)
            ));
            drop(held);
            assert!(timeout(REACHED, creating).await.unwrap().is_err());
            let unspent: Vec<_> = coordinator
                .store()
                .read()
                .await
                .get_unspent_notes(id)
                .unwrap()
                .iter()
                .map(|n| n.nullifier)
                .collect();
            assert!(unspent == vec![note.nullifier] && !coordinator.has_admitted_operation());
            coordinator.clear().await.unwrap();

            // 3. Not blocked on queued bind & requires rebind after clear
            let dir = tempfile::tempdir().unwrap();
            let (_m, wallet, coordinator) = bound_alice(dir.path()).await;
            let funding = wallet.shield_guard.lock().await;
            let bind = {
                let (w, c) = (Arc::clone(&wallet), Arc::clone(&coordinator));
                tokio::spawn(async move { w.bind_shielded(&seed(ALICE_PHRASE), &[0], &c).await })
            };
            let deadline = Instant::now() + REACHED;
            while wallet.shielded_config_lock.try_lock().is_ok() {
                assert!(Instant::now() < deadline, "bind never took config lock");
                sleep(Duration::from_millis(5)).await;
            }
            let returned = timeout(
                REACHED,
                create(&wallet, &coordinator, &alice_crypto(), &new),
            )
            .await
            .expect("does not wait for bind");
            assert!(!matches!(
                returned,
                Err(PlatformWalletError::WalletRemovedBeforeSend(_)
                    | PlatformWalletError::ShieldedNotBound)
            ));
            assert!(!bind.is_finished());
            drop(funding);
            timeout(REACHED, bind).await.unwrap().unwrap().unwrap();
            assert!(!coordinator.has_admitted_operation());

            coordinator.clear().await.unwrap();
            assert!(wallet.is_shielded_bound().await);
            assert!(matches!(
                create(&wallet, &coordinator, &alice_crypto(), &new).await,
                Err(PlatformWalletError::ShieldedNotBound)
            ));
            assert!(!coordinator.has_admitted_operation());
            wallet
                .bind_shielded(&seed(ALICE_PHRASE), &[0], &coordinator)
                .await
                .unwrap();
            let admitted = create(&wallet, &coordinator, &alice_crypto(), &new).await;
            assert!(!matches!(
                admitted,
                Err(PlatformWalletError::ShieldedNotBound
                    | PlatformWalletError::WalletRemovedBeforeSend(_))
            ));
        }
    }

    struct NoKeys;

    #[async_trait::async_trait]
    impl ContactCryptoProvider for NoKeys {
        async fn receiving_xpub(
            &self,
            _: &DerivationPath,
        ) -> Result<key_wallet::bip32::ExtendedPubKey, PlatformWalletError> {
            panic!("signer not asked")
        }
        async fn ecdh_shared_secret(
            &self,
            _: &DerivationPath,
            _: &PublicKey,
        ) -> Result<Zeroizing<[u8; 32]>, PlatformWalletError> {
            panic!("signer not asked")
        }
        async fn export_auto_accept_private_key(
            &self,
            _: &DerivationPath,
        ) -> Result<dpp::dashcore::crypto::ecdsa::EcdsaSecretKey, PlatformWalletError> {
            panic!("signer not asked")
        }
        async fn account_reference(
            &self,
            _: &DerivationPath,
            _: &[u8],
            _: u32,
            _: u32,
        ) -> Result<u32, PlatformWalletError> {
            panic!("signer not asked")
        }
        async fn unmask_account_reference(
            &self,
            _: &DerivationPath,
            _: &[u8],
            _: u32,
        ) -> Result<(u32, u32), PlatformWalletError> {
            panic!("signer not asked")
        }
        async fn contact_info_seal(
            &self,
            _: &DerivationPath,
            _: u32,
            _: &[u8; 32],
            _: &[u8],
            _: &[u8; 16],
        ) -> Result<ContactInfoSealed, PlatformWalletError> {
            panic!("signer not asked")
        }
        async fn contact_info_open(
            &self,
            _: &DerivationPath,
            _: u32,
            _: &[u8; 32],
            _: &[u8],
        ) -> Result<ContactInfoOpened, PlatformWalletError> {
            panic!("signer not asked")
        }
    }
}
