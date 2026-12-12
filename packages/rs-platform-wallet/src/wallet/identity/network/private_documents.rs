//! Read and decrypt entries of any private document type (protocol version 15)
//! for a wallet's identities.

use std::collections::{BTreeMap, BTreeSet};
use std::pin::pin;
use std::sync::Arc;

use dash_sdk::platform::private_document_entries::PrivateDocumentEntries;
use dash_sdk::platform::private_document_scan::{
    read_private_document_payload, PrivateDocumentPage, PrivateDocumentScanKeys,
    RejectedPrivateDocumentEntry, MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES,
};
use dash_sdk::platform::private_document_seal::is_private_document_key;
use dash_sdk::platform::{ContextProvider, Fetch};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::data_contract::DataContract;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, Purpose};
use dpp::platform_value::Value;
use dpp::prelude::Identifier;
use futures::StreamExt;
use key_wallet::bip32::{DerivationPath, KeyDerivationType};
use key_wallet::Network;
use platform_encryption::{OpenedPrivateDocumentEntry, PrivateDocumentAuthMode};
use secp256k1::{PublicKey, SecretKey};
use sha2::{Digest, Sha256};

use super::{identity_auth_derivation_path_for_type, ContactCryptoProvider, IdentityWallet};
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;

/// Key derivation paths a wallet's identities use to scan a private document store.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrivateDocumentKeyPaths {
    pub recipients: Vec<(Identifier, Vec<(KeyID, DerivationPath)>)>,
    pub senders: Vec<(Identifier, KeyID, DerivationPath)>,
}

impl PrivateDocumentKeyPaths {
    /// Derive [`PrivateDocumentScanKeys`] inside a crypto provider.
    pub fn scan_keys<E>(
        &self,
        derive: impl FnMut(&DerivationPath) -> Result<SecretKey, E>,
    ) -> Result<PrivateDocumentScanKeys, E> {
        PrivateDocumentScanKeys::derive(&self.recipients, &self.senders, derive)
    }

    /// Add `identity`'s recipient and sender scanning key paths at `identity_index`.
    pub(super) fn add_identity(
        &mut self,
        network: Network,
        identity_index: u32,
        identity: &Identity,
    ) -> Result<AddedIdentity, PlatformWalletError> {
        let identity_id = identity.id();
        identity_auth_derivation_path_for_type(
            network,
            KeyDerivationType::ECDSA,
            identity_index,
            0,
        )?;
        let mut recipient_paths = Vec::new();
        let mut sender_paths = Vec::new();
        let mut keys_without_slot = Vec::new();
        for (key_id, key) in identity.public_keys() {
            if !scanning_key(key) {
                continue;
            }
            let Ok(path) = identity_auth_derivation_path_for_type(
                network,
                KeyDerivationType::ECDSA,
                identity_index,
                *key_id,
            ) else {
                keys_without_slot.push(*key_id);
                continue;
            };
            if key.purpose() == Purpose::ENCRYPTION {
                sender_paths.push((identity_id, *key_id, path.clone()));
            }
            recipient_paths.push((*key_id, path));
        }
        let added = !recipient_paths.is_empty();
        if added {
            self.recipients.push((identity_id, recipient_paths));
            self.senders.extend(sender_paths);
        }
        Ok(AddedIdentity {
            added,
            keys_without_slot,
        })
    }

    /// Deterministic SHA-256 fingerprint of all recipient and sender paths.
    pub fn fingerprint(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update((self.recipients.len() as u64).to_le_bytes());
        for (identity_id, keys) in &self.recipients {
            hasher.update(identity_id.as_bytes());
            hasher.update((keys.len() as u64).to_le_bytes());
            for (key_id, path) in keys {
                hasher.update(key_id.to_le_bytes());
                hash_path(&mut hasher, path);
            }
        }
        hasher.update((self.senders.len() as u64).to_le_bytes());
        for (identity_id, key_id, path) in &self.senders {
            hasher.update(identity_id.as_bytes());
            hasher.update(key_id.to_le_bytes());
            hash_path(&mut hasher, path);
        }
        hasher.finalize().into()
    }
}

fn hash_path(hasher: &mut Sha256, path: &DerivationPath) {
    let path = path.to_string();
    hasher.update((path.len() as u64).to_le_bytes());
    hasher.update(path.as_bytes());
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct AddedIdentity {
    pub(super) added: bool,
    pub(super) keys_without_slot: Vec<KeyID>,
}

fn scanning_key(key: &IdentityPublicKey) -> bool {
    is_private_document_key(key)
}

type RegisteredKeys = BTreeMap<(Identifier, KeyID), Vec<u8>>;

struct KeyPathsOfWallet {
    identities: Vec<Identifier>,
    paths: PrivateDocumentKeyPaths,
    registered: RegisteredKeys,
    keys_without_slot: Vec<(Identifier, KeyID)>,
}

const PRIVATE_DOCUMENT_SCAN_BATCH_PAGES: usize = MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES;

/// Direction of an opened private document entry relative to the wallet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PrivateDocumentDirection {
    Received,
    Sent,
}

/// An opened or recovered entry from a private document store.
#[derive(Clone, Debug, PartialEq)]
pub struct OpenedPrivateDocument {
    pub position: u64,
    pub block_height: u64,
    pub block_time_ms: u64,
    pub direction: PrivateDocumentDirection,
    pub wallet_identity_id: Identifier,
    pub wallet_key_id: KeyID,
    pub recipient_identity_id: Identifier,
    pub auth_mode: PrivateDocumentAuthMode,
    pub claimed_sender: Option<(Identifier, KeyID)>,
    pub commitment: [u8; 32],
    pub properties: Result<BTreeMap<String, Value>, String>,
}

/// Caller-held resume cursor for reading a private document store.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PrivateDocumentCursor {
    pub position: u64,
    pub proved_total_count: Option<u64>,
    pub key_set: [u8; 32],
    pub store: [u8; 32],
}

/// Fingerprint identifying a `(network, data_contract_id, document_type_name)` private store.
pub fn private_document_store_fingerprint(
    network: Network,
    data_contract_id: &Identifier,
    document_type_name: &str,
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"Dash/PrivateDocumentStore");
    let network = network.to_string();
    hasher.update((network.len() as u64).to_le_bytes());
    hasher.update(network.as_bytes());
    hasher.update(data_contract_id.as_bytes());
    hasher.update((document_type_name.len() as u64).to_le_bytes());
    hasher.update(document_type_name.as_bytes());
    hasher.finalize().into()
}

/// Result of reading pages from a private document store.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PrivateDocumentRead {
    pub identities: Vec<Identifier>,
    pub entries: Vec<OpenedPrivateDocument>,
    pub rejected: Vec<RejectedPrivateDocumentEntry>,
    pub unscanned_keys: Vec<(Identifier, KeyID)>,
    pub pages_read: usize,
    pub cursor: PrivateDocumentCursor,
    pub restarted: bool,
    pub complete: bool,
}

struct PageEntry<'a> {
    position: u64,
    block_height: u64,
    block_time_ms: u64,
    direction: PrivateDocumentDirection,
    wallet_identity_id: Identifier,
    wallet_key_id: KeyID,
    entry: &'a OpenedPrivateDocumentEntry,
}

impl PageEntry<'_> {
    fn into_document(
        self,
        properties: Result<BTreeMap<String, Value>, String>,
    ) -> OpenedPrivateDocument {
        let auth_mode = self.entry.auth_mode();
        OpenedPrivateDocument {
            position: self.position,
            block_height: self.block_height,
            block_time_ms: self.block_time_ms,
            direction: self.direction,
            wallet_identity_id: self.wallet_identity_id,
            wallet_key_id: self.wallet_key_id,
            recipient_identity_id: Identifier::from(*self.entry.recipient_identity_id()),
            auth_mode,
            claimed_sender: (auth_mode != PrivateDocumentAuthMode::Anonymous).then(|| {
                (
                    Identifier::from(*self.entry.sender_identity_id()),
                    self.entry.sender_key_id(),
                )
            }),
            commitment: *self.entry.commitment(),
            properties,
        }
    }
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    async fn private_document_key_paths(&self) -> Result<KeyPathsOfWallet, PlatformWalletError> {
        let wallet_id = self.wallet_id;
        let network = self.sdk.network;
        self.read_wallet_info(|info| {
            let mut identities = Vec::new();
            let mut paths = PrivateDocumentKeyPaths::default();
            let mut registered = RegisteredKeys::new();
            let mut keys_without_slot = Vec::new();
            for managed in info.identity_manager.wallet_managed_identities(&wallet_id) {
                let Some(identity_index) = managed.identity_index else {
                    continue;
                };
                let identity = &managed.identity;
                let identity_id = identity.id();
                for (key_id, key) in identity.public_keys() {
                    if scanning_key(key) {
                        registered.insert((identity_id, *key_id), key.data().to_vec());
                    }
                }
                let added = paths.add_identity(network, identity_index, identity)?;
                keys_without_slot.extend(
                    added
                        .keys_without_slot
                        .into_iter()
                        .map(|key_id| (identity_id, key_id)),
                );
                if added.added {
                    identities.push(identity_id);
                }
            }
            Ok(KeyPathsOfWallet {
                identities,
                paths,
                registered,
                keys_without_slot,
            })
        })
        .await?
    }

    async fn keys_the_wallet_derives<C>(
        crypto: &C,
        paths: PrivateDocumentKeyPaths,
        registered: &RegisteredKeys,
    ) -> Result<(PrivateDocumentKeyPaths, Vec<(Identifier, KeyID)>), PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        let candidate_paths: Vec<DerivationPath> = paths
            .recipients
            .iter()
            .flat_map(|(_, keys)| keys.iter().map(|(_, path)| path.clone()))
            .collect();
        let public_keys = crypto.extended_public_keys(&candidate_paths).await?;
        if public_keys.len() != candidate_paths.len() {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "the crypto provider derived {} public keys for {} paths",
                public_keys.len(),
                candidate_paths.len()
            )));
        }
        let mut public_keys = public_keys.into_iter();
        let mut derived = PrivateDocumentKeyPaths::default();
        let mut scanned: BTreeSet<(Identifier, KeyID)> = BTreeSet::new();
        for (identity_id, keys) in paths.recipients {
            let mut kept = Vec::with_capacity(keys.len());
            for (key_id, path) in keys {
                let Some(pk) = public_keys.next() else {
                    break;
                };
                let derived_key = pk.public_key.to_compressed();
                let matches = registered
                    .get(&(identity_id, key_id))
                    .and_then(|data| PublicKey::from_slice(data).ok())
                    .is_some_and(|reg| reg.serialize()[..] == derived_key[..]);
                if matches {
                    scanned.insert((identity_id, key_id));
                    kept.push((key_id, path));
                }
            }
            if !kept.is_empty() {
                derived.recipients.push((identity_id, kept));
            }
        }
        let unscanned = registered
            .keys()
            .filter(|key| !scanned.contains(key))
            .copied()
            .collect();
        derived.senders = paths
            .senders
            .into_iter()
            .filter(|(id, key_id, _)| scanned.contains(&(*id, *key_id)))
            .collect();
        Ok((derived, unscanned))
    }

    async fn newer_private_document_contract(
        &self,
        held: &DataContract,
        data_contract_id: Identifier,
        document_type_name: &str,
    ) -> Result<Option<Arc<DataContract>>, PlatformWalletError> {
        let Some(fetched) = DataContract::fetch(&self.sdk, data_contract_id).await? else {
            return Ok(None);
        };
        let is_private = |c: &DataContract| {
            c.document_type_for_name(document_type_name)
                .is_ok_and(|dt| dt.is_private())
        };
        if fetched.version() <= held.version() || !is_private(&fetched) {
            return Ok(None);
        }
        let fetched = Arc::new(fetched);
        if let Some(provider) = self.sdk.context_provider() {
            provider.register_data_contract(Arc::clone(&fetched));
            if let Some(retained) = provider
                .get_data_contract(&data_contract_id, self.sdk.version())
                .ok()
                .flatten()
                .filter(|r| r.version() >= fetched.version() && is_private(r))
            {
                return Ok(Some(retained));
            }
        }
        Ok(Some(fetched))
    }

    /// Read up to `max_pages` proved pages of `document_type_name` on `data_contract_id`
    /// starting at `from` (or 0 when `None`), restarting from 0 if the wallet's scannable key
    /// set changed.
    pub async fn read_private_document_entries<C>(
        &self,
        crypto: &C,
        data_contract_id: Identifier,
        document_type_name: &str,
        from: Option<PrivateDocumentCursor>,
        max_pages: usize,
    ) -> Result<PrivateDocumentRead, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        Box::pin(async move {
            let store = private_document_store_fingerprint(
                self.sdk.network,
                &data_contract_id,
                document_type_name,
            );
            if from.is_some_and(|cursor| cursor.store != store) {
                return Err(PlatformWalletError::InvalidParameter(format!(
                    "the cursor was read from another store than the private type \
                 \"{document_type_name}\" of contract {data_contract_id}"
                )));
            }
            let KeyPathsOfWallet {
                identities,
                paths,
                registered,
                keys_without_slot,
            } = self.private_document_key_paths().await?;
            if identities.is_empty() || max_pages == 0 {
                return Ok(PrivateDocumentRead {
                    identities,
                    unscanned_keys: keys_without_slot,
                    cursor: from.unwrap_or(PrivateDocumentCursor {
                        key_set: paths.fingerprint(),
                        store,
                        ..Default::default()
                    }),
                    ..Default::default()
                });
            }
            self.verify_seed_binds(crypto).await?;
            let (paths, unscanned_keys) =
                Self::keys_the_wallet_derives(crypto, paths, &registered).await?;
            let key_set = paths.fingerprint();
            let restarted = from.is_some_and(|cursor| cursor.key_set != key_set);
            let start_position = from
                .filter(|cursor| cursor.key_set == key_set)
                .map_or(0, |cursor| cursor.position);
            let mut read = PrivateDocumentRead {
                identities: paths.recipients.iter().map(|(id, _)| *id).collect(),
                unscanned_keys,
                cursor: PrivateDocumentCursor {
                    position: start_position,
                    proved_total_count: from.and_then(|c| c.proved_total_count),
                    key_set,
                    store,
                },
                restarted,
                ..Default::default()
            };
            if read.identities.is_empty() {
                return Ok(read);
            }

            let mut contract = self
                .sdk
                .fetch_private_document_contract(data_contract_id, document_type_name)
                .await?;
            // Always refresh the contract unconditionally so network traffic does not leak hits.
            if let Some(newer) = self
                .newer_private_document_contract(&contract, data_contract_id, document_type_name)
                .await?
            {
                contract = newer;
            }
            ensure_one_private_document_bucket(&contract, data_contract_id, document_type_name)?;
            let platform_version = self.sdk.version();

            let mut batches = pin!(self
                .sdk
                .private_document_pages(
                    data_contract_id,
                    document_type_name,
                    start_position,
                    max_pages.min(MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES),
                )
                .take(max_pages)
                .ready_chunks(PRIVATE_DOCUMENT_SCAN_BATCH_PAGES));
            while let Some(batch) = batches.next().await {
                let fetched = batch
                    .into_iter()
                    .collect::<Result<Vec<PrivateDocumentPage>, _>>()?;
                let pages: Vec<(u64, &PrivateDocumentEntries)> = fetched
                    .iter()
                    .map(|p| (p.start_position, &p.entries))
                    .collect();
                let scans = crypto
                    .scan_private_document_pages(
                        &paths,
                        data_contract_id,
                        document_type_name,
                        &pages,
                    )
                    .await?;
                if scans.len() != fetched.len() {
                    return Err(PlatformWalletError::InvalidIdentityData(format!(
                        "the crypto provider sorted {} pages into {} scans",
                        fetched.len(),
                        scans.len()
                    )));
                }
                for scan in scans {
                    if !scan.is_of_store(&data_contract_id, document_type_name) {
                        return Err(PlatformWalletError::InvalidIdentityData(format!(
                        "the crypto provider scanned a page of the store of \"{}\" of contract \
                         {}, not of \"{document_type_name}\" of contract {data_contract_id}",
                        scan.document_type_name, scan.contract_id
                    )));
                    }
                    read.pages_read += 1;
                    read.cursor.position = scan.next_position;
                    read.cursor.proved_total_count = Some(
                        read.cursor
                            .proved_total_count
                            .map_or(scan.total_count, |proved| proved.max(scan.total_count)),
                    );
                    let received = scan.received.iter().map(|r| PageEntry {
                        position: r.position,
                        block_height: r.block_height,
                        block_time_ms: r.block_time_ms,
                        direction: PrivateDocumentDirection::Received,
                        wallet_identity_id: r.recipient_identity_id,
                        wallet_key_id: r.recipient_key_id,
                        entry: &r.entry,
                    });
                    let sent = scan.sent.iter().map(|s| PageEntry {
                        position: s.position,
                        block_height: s.block_height,
                        block_time_ms: s.block_time_ms,
                        direction: PrivateDocumentDirection::Sent,
                        wallet_identity_id: s.sender_identity_id,
                        wallet_key_id: s.outgoing_key_id,
                        entry: &s.entry,
                    });
                    let mut page_entries: Vec<PageEntry> = received.chain(sent).collect();
                    page_entries.sort_by_key(|e| (e.position, e.direction));
                    for page_entry in page_entries {
                        let properties = read_private_document_payload(
                            &contract,
                            document_type_name,
                            page_entry.entry.payload(),
                            platform_version,
                        );
                        read.entries.push(page_entry.into_document(properties));
                    }
                    read.rejected.extend(scan.rejected);
                }
            }
            read.complete = read.pages_read > 0
                && read
                    .cursor
                    .proved_total_count
                    .is_some_and(|total| read.cursor.position >= total);
            Ok(read)
        })
        .await
    }
}

fn ensure_one_private_document_bucket(
    contract: &DataContract,
    data_contract_id: Identifier,
    document_type_name: &str,
) -> Result<(), PlatformWalletError> {
    let buckets = contract
        .document_type_for_name(document_type_name)
        .ok()
        .and_then(|dt| dt.private_document())
        .map_or(1, |pd| pd.buckets());
    if buckets > 1 {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "the private type \"{document_type_name}\" of contract {data_contract_id} spreads its \
             entries over {buckets} buckets, and this reader reads only bucket 0: it does not \
             read a type of buckets"
        )));
    }
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::changeset::PlatformWalletPersistence;
    use crate::test_support::doubles::NoopEventHandler;
    use crate::util::lock_unpoisoned;
    use crate::wallet::identity::network::SeedCryptoProvider;
    use crate::wallet::persister::NoPlatformPersistence;
    use crate::wallet::platform_wallet::PlatformWallet;
    use crate::PlatformWalletManager;
    use dash_sdk::error::ContextProviderError;
    use dash_sdk::platform::private_document_entries::{
        PrivateDocumentEntriesQuery, PrivateDocumentEntry,
    };
    use dash_sdk::platform::ContextProvider;
    use dash_sdk::SdkBuilder;
    use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
    use dpp::data_contract::document_type::definition::DocumentTypeDefinition;
    use dpp::data_contract::document_type::encode_private_document_payload;
    use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
    use dpp::data_contract::TokenConfiguration;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{KeyType, SecurityLevel};
    use dpp::platform_value::string_encoding::Encoding;
    use dpp::platform_value::{to_value, BinaryData};
    use dpp::version::{PlatformVersion, TryFromPlatformVersioned};
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use platform_encryption::{
        private_document_outgoing_viewing_key, seal_private_document_entry,
        PrivateDocumentEnvelopeError, PrivateDocumentRecipient, PrivateDocumentSender,
        PrivateDocumentTarget,
    };
    use serde_json::json;
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};

    pub(crate) const ALICE_PHRASE: &str =
        "abandon abandon abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon about";
    pub(crate) const BOB_PHRASE: &str =
        "legal winner thank year wave sausage worth useful legal winner thank yellow";
    pub(crate) const ALICE: [u8; 32] = [0xA1; 32];
    const CAROL: [u8; 32] = [0xC2; 32];
    const DAVE: [u8; 32] = [0xD3; 32];
    pub(crate) const CONTRACT_ID: [u8; 32] = [7; 32];
    pub(crate) const TYPE_NAME: &str = "secret";
    pub(crate) const ENTRY_SIZE: usize = 400;
    const BLOCK_TIME_MS: u64 = 1_700_000_000_000;
    const SIGNING_KEY_ID: KeyID = 0;
    pub(crate) const ENCRYPTION_KEY_ID: KeyID = 1;
    pub(crate) const DECRYPTION_KEY_ID: KeyID = 2;

    struct HeldContract {
        held: Mutex<Option<Arc<DataContract>>>,
        promoted: Option<Arc<DataContract>>,
    }

    impl ContextProvider for HeldContract {
        fn get_data_contract(
            &self,
            id: &Identifier,
            _: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            Ok(lock_unpoisoned(&self.held)
                .as_ref()
                .filter(|c| c.id() == *id)
                .cloned())
        }
        fn register_data_contract(&self, contract: Arc<DataContract>) {
            *lock_unpoisoned(&self.held) = Some(self.promoted.clone().unwrap_or(contract));
        }
        fn get_token_configuration(
            &self,
            _: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            Ok(None)
        }
        fn get_quorum_public_key(
            &self,
            _: u32,
            _: [u8; 32],
            _: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            Err(ContextProviderError::Config("no quorum keys".into()))
        }
        fn get_platform_activation_height(&self) -> Result<u32, ContextProviderError> {
            Ok(1)
        }
    }

    pub(crate) fn contract() -> DataContract {
        contract_at(1)
    }

    fn contract_at(version: u32) -> DataContract {
        let mut secret_properties = json!({
            "text": { "type": "string", "minLength": 3, "maxLength": 40, "position": 0 },
            "count": { "type": "integer", "minimum": 0, "maximum": 255, "position": 1 }
        });
        if version >= 2 {
            secret_properties["mood"] = json!({ "type": "string", "maxLength": 10, "position": 2 });
        }
        if version >= 3 {
            secret_properties["tag"] = json!({ "type": "string", "maxLength": 10, "position": 3 });
        }
        DataContract::from_value(to_value(json!({
            "$formatVersion": "1",
            "id": Identifier::from(CONTRACT_ID).to_string(Encoding::Base58),
            "ownerId": Identifier::from([8; 32]).to_string(Encoding::Base58),
            "version": version,
            "documentSchemas": {
                "secret": { "type": "object", "private": { "entrySize": ENTRY_SIZE }, "documentsMutable": false, "canBeDeleted": false, "properties": secret_properties, "required": ["text"], "additionalProperties": false },
                "note": { "type": "object", "properties": { "text": { "type": "string", "maxLength": 63, "position": 0 } }, "additionalProperties": false }
            }
        })).unwrap(), true, PlatformVersion::latest()).unwrap()
    }

    pub(crate) fn seed(phrase: &str) -> [u8; 64] {
        *Mnemonic::from_phrase(phrase).unwrap().to_seed("")
    }

    pub(crate) fn identity_secret_key(phrase: &str, key_id: KeyID) -> SecretKey {
        let wallet = key_wallet::wallet::Wallet::from_seed_bytes(
            seed(phrase),
            Network::Testnet,
            WalletAccountCreationOptions::None,
        )
        .unwrap();
        let path = identity_auth_derivation_path_for_type(
            Network::Testnet,
            KeyDerivationType::ECDSA,
            0,
            key_id,
        )
        .unwrap();
        SecretKey::from_secret_bytes(
            *wallet
                .derive_extended_private_key(&path)
                .unwrap()
                .private_key
                .to_bytes(),
        )
        .unwrap()
    }

    fn key_v0(
        id: KeyID,
        purpose: Purpose,
        security_level: SecurityLevel,
        sk: &SecretKey,
    ) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose,
            security_level,
            key_type: KeyType::ECDSA_SECP256K1,
            data: BinaryData::new(PublicKey::from_secret_key(sk).serialize().to_vec()),
            ..Default::default()
        }
        .into()
    }

    pub(crate) fn identity(phrase: &str, id: [u8; 32], scanning_keys: bool) -> Identity {
        let mk =
            |kid, purpose, level| key_v0(kid, purpose, level, &identity_secret_key(phrase, kid));
        let mut keys = vec![mk(
            SIGNING_KEY_ID,
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
        )];
        if scanning_keys {
            keys.push(mk(
                ENCRYPTION_KEY_ID,
                Purpose::ENCRYPTION,
                SecurityLevel::MEDIUM,
            ));
            keys.push(mk(
                DECRYPTION_KEY_ID,
                Purpose::DECRYPTION,
                SecurityLevel::MEDIUM,
            ));
        }
        IdentityV0 {
            id: Identifier::from(id),
            public_keys: keys.into_iter().map(|k| (k.id(), k)).collect(),
            balance: 0,
            revision: 0,
        }
        .into()
    }

    pub(crate) async fn wallet(
        phrase: &str,
        own: &Identity,
    ) -> (
        PlatformWalletManager<NoPlatformPersistence>,
        Arc<PlatformWallet>,
    ) {
        wallet_with(phrase, own, Some(contract()), Some(contract())).await
    }

    async fn wallet_with(
        phrase: &str,
        own: &Identity,
        held: Option<DataContract>,
        proved: Option<DataContract>,
    ) -> (
        PlatformWalletManager<NoPlatformPersistence>,
        Arc<PlatformWallet>,
    ) {
        wallet_on_backend(
            Arc::new(NoPlatformPersistence),
            phrase,
            own,
            HeldContract {
                held: Mutex::new(held.map(Arc::new)),
                promoted: None,
            },
            proved,
        )
        .await
    }

    #[cfg(feature = "shielded")]
    pub(crate) async fn wallet_keeping<P: PlatformWalletPersistence + 'static>(
        persistence: Arc<P>,
        phrase: &str,
        own: &Identity,
    ) -> (PlatformWalletManager<P>, Arc<PlatformWallet>) {
        wallet_on_backend(
            persistence,
            phrase,
            own,
            HeldContract {
                held: Mutex::new(Some(Arc::new(contract()))),
                promoted: None,
            },
            Some(contract()),
        )
        .await
    }

    async fn wallet_on_backend<P: PlatformWalletPersistence + 'static>(
        persistence: Arc<P>,
        phrase: &str,
        own: &Identity,
        provider: HeldContract,
        proved: Option<DataContract>,
    ) -> (PlatformWalletManager<P>, Arc<PlatformWallet>) {
        let mut sdk = SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(PlatformVersion::latest())
            .with_context_provider(provider)
            .build()
            .unwrap();
        if let Some(p) = proved {
            sdk.mock()
                .expect_fetch(Identifier::from(CONTRACT_ID), Some(p))
                .await
                .unwrap();
        }
        let manager =
            PlatformWalletManager::new(Arc::new(sdk), persistence, Arc::new(NoopEventHandler));
        let wallet = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed(phrase),
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .unwrap();
        wallet
            .identity()
            .write_wallet_info(|info| {
                info.identity_manager
                    .add_identity(
                        own.clone(),
                        0,
                        wallet.wallet_id(),
                        &wallet.identity().persister,
                    )
                    .unwrap();
            })
            .await
            .unwrap();
        (manager, wallet)
    }

    pub(crate) async fn serve_page(
        wallet: &PlatformWallet,
        start: u64,
        entries: Vec<Vec<u8>>,
        total_count: u64,
    ) {
        let mut sdk = (*wallet.identity().sdk).clone();
        let page = PrivateDocumentEntries {
            chunk_power: Some(1),
            entries: entries
                .into_iter()
                .zip(start..)
                .map(|(data, position)| PrivateDocumentEntry {
                    position,
                    block_height: 10 + position,
                    block_time_ms: BLOCK_TIME_MS + position,
                    data,
                })
                .collect(),
            total_count,
        };
        sdk.mock()
            .expect_fetch(
                PrivateDocumentEntriesQuery::new(Identifier::from(CONTRACT_ID), TYPE_NAME, start),
                Some(page),
            )
            .await
            .unwrap();
    }

    fn payload(properties: serde_json::Value) -> Vec<u8> {
        payload_under(&contract(), properties)
    }

    fn payload_under(contract: &DataContract, properties: serde_json::Value) -> Vec<u8> {
        encode_private_document_payload(
            contract.document_type_for_name(TYPE_NAME).unwrap(),
            to_value(properties)
                .unwrap()
                .into_btree_string_map()
                .unwrap(),
        )
        .unwrap()
    }

    fn seal(
        recipient: [u8; 32],
        recipient_key: &SecretKey,
        sender: &PrivateDocumentSender,
        outgoing_secret: &SecretKey,
        payload: &[u8],
        seed: u8,
    ) -> Vec<u8> {
        seal_private_document_entry(
            &PrivateDocumentTarget {
                contract_id: CONTRACT_ID,
                document_type_name: TYPE_NAME,
            },
            ENTRY_SIZE,
            &PrivateDocumentRecipient {
                identity_id: recipient,
                public_key: &PublicKey::from_secret_key(recipient_key),
            },
            sender,
            payload,
            &private_document_outgoing_viewing_key(&outgoing_secret.to_secret_bytes()),
            &[seed; 32],
        )
        .unwrap()
    }

    fn other_key(byte: u8) -> SecretKey {
        SecretKey::from_secret_bytes([byte; 32]).unwrap()
    }
    fn to_alice(payload: &[u8], seed: u8) -> Vec<u8> {
        seal(
            ALICE,
            &identity_secret_key(ALICE_PHRASE, DECRYPTION_KEY_ID),
            &PrivateDocumentSender::Anonymous,
            &other_key(0xC0),
            payload,
            seed,
        )
    }
    fn test_store() -> [u8; 32] {
        private_document_store_fingerprint(
            Network::Testnet,
            &Identifier::from(CONTRACT_ID),
            TYPE_NAME,
        )
    }

    async fn read_from(
        wallet: &PlatformWallet,
        from: Option<PrivateDocumentCursor>,
        max_pages: usize,
    ) -> PrivateDocumentRead {
        let crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        wallet
            .identity()
            .read_private_document_entries(
                &crypto,
                Identifier::from(CONTRACT_ID),
                TYPE_NAME,
                from,
                max_pages,
            )
            .await
            .unwrap()
    }

    #[test]
    fn should_refuse_multi_bucket_types_and_collect_expected_key_paths() {
        let pv = PlatformVersion::latest();
        let contract_in = |buckets: Option<u16>| {
            let c = DataContract::from_value(to_value(json!({
                "$formatVersion": "1", "id": Identifier::from([7; 32]).to_string(Encoding::Base58),
                "ownerId": Identifier::from([8; 32]).to_string(Encoding::Base58), "version": 1,
                "documentSchemas": { "secret": { "type": "object", "private": { "entrySize": 585 }, "documentsMutable": false, "canBeDeleted": false, "properties": { "a": { "type": "u8", "position": 0 } }, "additionalProperties": false } }
            })).unwrap(), true, pv).unwrap();
            let mut defs = DataContractInSerializationFormat::try_from_platform_versioned(c, pv)
                .unwrap()
                .try_as_definitions(pv)
                .unwrap();
            if let Some(DocumentTypeDefinition::V0(secret)) =
                defs.document_definitions.get_mut("secret")
            {
                secret.private.as_mut().unwrap().buckets = buckets;
            }
            DataContract::try_from_platform_versioned(
                DataContractInSerializationFormat::V3(defs),
                true,
                &mut vec![],
                pv,
            )
            .unwrap()
        };
        let id = Identifier::from([7; 32]);
        for buckets in [None, Some(1)] {
            ensure_one_private_document_bucket(&contract_in(buckets), id, "secret").unwrap();
        }
        assert!(
            matches!(ensure_one_private_document_bucket(&contract_in(Some(16)), id, "secret"), Err(PlatformWalletError::InvalidParameter(ref m)) if m.contains("16 buckets"))
        );

        let alice = identity(ALICE_PHRASE, ALICE, true);
        let mut paths = PrivateDocumentKeyPaths::default();
        assert!(
            paths
                .add_identity(Network::Testnet, 0, &alice)
                .unwrap()
                .added
        );
        let path = |kid| {
            identity_auth_derivation_path_for_type(
                Network::Testnet,
                KeyDerivationType::ECDSA,
                0,
                kid,
            )
            .unwrap()
        };
        assert_eq!(
            paths,
            PrivateDocumentKeyPaths {
                recipients: vec![(
                    Identifier::from(ALICE),
                    vec![
                        (ENCRYPTION_KEY_ID, path(ENCRYPTION_KEY_ID)),
                        (DECRYPTION_KEY_ID, path(DECRYPTION_KEY_ID))
                    ]
                )],
                senders: vec![(
                    Identifier::from(ALICE),
                    ENCRYPTION_KEY_ID,
                    path(ENCRYPTION_KEY_ID)
                )],
            }
        );
        let mut none = PrivateDocumentKeyPaths::default();
        assert_eq!(
            none.add_identity(Network::Testnet, 0, &identity(ALICE_PHRASE, ALICE, false))
                .unwrap(),
            AddedIdentity::default()
        );
        assert_ne!(paths.fingerprint(), none.fingerprint());
        let mut bad_idx = PrivateDocumentKeyPaths::default();
        assert!(
            bad_idx
                .add_identity(Network::Testnet, 0x8000_0000, &alice)
                .is_err()
                && bad_idx == PrivateDocumentKeyPaths::default()
        );
    }

    #[tokio::test]
    async fn should_read_decrypt_and_reject_mismatched_private_document_entries() {
        let alice = identity(ALICE_PHRASE, ALICE, true);
        let (alice_dec, alice_enc, carol_key) = (
            identity_secret_key(ALICE_PHRASE, DECRYPTION_KEY_ID),
            identity_secret_key(ALICE_PHRASE, ENCRYPTION_KEY_ID),
            other_key(0xC0),
        );

        let (_m, w) = wallet(ALICE_PHRASE, &alice).await;
        serve_page(
            &w,
            0,
            vec![
                seal(
                    ALICE,
                    &alice_dec,
                    &PrivateDocumentSender::DeniableMac {
                        identity_id: CAROL,
                        key_id: 4,
                        secret_key: &carol_key,
                    },
                    &carol_key,
                    &payload(json!({ "text": "hello Alice", "count": 3 })),
                    1,
                ),
                seal(
                    DAVE,
                    &other_key(0xD0),
                    &PrivateDocumentSender::Anonymous,
                    &carol_key,
                    &payload(json!({ "text": "not for Alice" })),
                    2,
                ),
            ],
            4,
        )
        .await;
        serve_page(
            &w,
            2,
            vec![
                seal(
                    DAVE,
                    &other_key(0xD0),
                    &PrivateDocumentSender::Anonymous,
                    &alice_enc,
                    &payload(json!({ "text": "hello Dave" })),
                    3,
                ),
                seal(
                    ALICE,
                    &alice_enc,
                    &PrivateDocumentSender::Anonymous,
                    &carol_key,
                    &payload(json!({ "text": "no" })),
                    4,
                ),
            ],
            4,
        )
        .await;
        let read = read_from(&w, None, usize::MAX).await;
        assert_eq!(
            (
                &read.identities,
                read.pages_read,
                read.cursor.position,
                read.cursor.proved_total_count
            ),
            (&vec![Identifier::from(ALICE)], 2, 4, Some(4))
        );
        assert!(read.complete && !read.restarted && read.rejected.is_empty());
        assert_eq!(
            read.entries
                .iter()
                .map(|e| (
                    e.position,
                    e.direction,
                    e.wallet_key_id,
                    e.recipient_identity_id,
                    e.claimed_sender
                ))
                .collect::<Vec<_>>(),
            vec![
                (
                    0,
                    PrivateDocumentDirection::Received,
                    DECRYPTION_KEY_ID,
                    Identifier::from(ALICE),
                    Some((Identifier::from(CAROL), 4))
                ),
                (
                    2,
                    PrivateDocumentDirection::Sent,
                    ENCRYPTION_KEY_ID,
                    Identifier::from(DAVE),
                    None
                ),
                (
                    3,
                    PrivateDocumentDirection::Received,
                    ENCRYPTION_KEY_ID,
                    Identifier::from(ALICE),
                    None
                ),
            ]
        );
        let r0 = &read.entries[0];
        assert_eq!(
            (
                r0.wallet_identity_id,
                r0.auth_mode,
                r0.block_height,
                r0.block_time_ms
            ),
            (
                Identifier::from(ALICE),
                PrivateDocumentAuthMode::DeniableMac,
                10,
                BLOCK_TIME_MS
            )
        );
        let props = r0.properties.as_ref().unwrap();
        assert_eq!(
            (
                props.len(),
                props.get("text"),
                props.get("count").map(|c| c.to_integer::<u64>().unwrap())
            ),
            (2, Some(&Value::Text("hello Alice".into())), Some(3))
        );
        assert_eq!(
            read.entries[1].properties,
            Ok(BTreeMap::from([(
                "text".into(),
                Value::Text("hello Dave".into())
            )]))
        );
        assert!(read.entries[2]
            .properties
            .as_ref()
            .unwrap_err()
            .contains("text"));

        let (_m, w2) = wallet(ALICE_PHRASE, &alice).await;
        serve_page(
            &w2,
            0,
            vec![seal(
                DAVE,
                &alice_dec,
                &PrivateDocumentSender::Anonymous,
                &carol_key,
                &payload(json!({ "text": "for Dave" })),
                1,
            )],
            1,
        )
        .await;
        let r = read_from(&w2, None, usize::MAX).await;
        assert!(
            r.entries.is_empty()
                && r.complete
                && r.rejected
                    == vec![RejectedPrivateDocumentEntry {
                        position: 0,
                        block_height: 10,
                        error: PrivateDocumentEnvelopeError::WrongRecipient
                    }]
        );
    }

    #[tokio::test]
    async fn should_resume_cursor_and_restart_when_private_document_keys_change() {
        let alice = identity(ALICE_PHRASE, ALICE, true);
        let (alice_enc, carol_key) = (
            identity_secret_key(ALICE_PHRASE, ENCRYPTION_KEY_ID),
            other_key(0xC0),
        );
        let hello = payload(json!({ "text": "hello Alice" }));

        let (_m, w) = wallet(ALICE_PHRASE, &alice).await;
        serve_page(&w, 0, vec![to_alice(&hello, 1), to_alice(&hello, 2)], 3).await;
        serve_page(&w, 2, vec![to_alice(&hello, 3)], 3).await;
        let first = read_from(&w, None, 1).await;
        assert_eq!(
            (
                first.pages_read,
                first.cursor.position,
                first.cursor.proved_total_count,
                first.complete,
                first.entries.len()
            ),
            (1, 2, Some(3), false, 2)
        );
        let rest = read_from(&w, Some(first.cursor), 1).await;
        assert!(
            (
                rest.pages_read,
                rest.cursor.position,
                rest.complete,
                rest.restarted
            ) == (1, 3, true, false)
                && rest.entries.iter().map(|e| e.position).collect::<Vec<_>>() == vec![2]
        );
        serve_page(&w, 3, vec![], 3).await;
        let end = read_from(&w, Some(rest.cursor), usize::MAX).await;
        assert_eq!(
            (
                end.pages_read,
                end.cursor.position,
                end.complete,
                end.entries.is_empty()
            ),
            (1, 3, true, true)
        );

        let (_m, w) = wallet(ALICE_PHRASE, &alice).await;
        serve_page(&w, 0, vec![to_alice(&hello, 1), to_alice(&hello, 2)], 5).await;
        serve_page(&w, 2, vec![to_alice(&hello, 3), to_alice(&hello, 4)], 4).await;
        let first = read_from(&w, None, 1).await;
        let behind = read_from(&w, Some(first.cursor), 1).await;
        assert_eq!(
            (
                first.cursor.proved_total_count,
                behind.cursor.position,
                behind.cursor.proved_total_count,
                behind.complete
            ),
            (Some(5), 4, Some(5), false)
        );

        let (_m, w) = wallet(ALICE_PHRASE, &alice).await;
        serve_page(&w, 0, vec![to_alice(&hello, 1), to_alice(&hello, 2)], 2).await;
        let r = read_from(
            &w,
            Some(PrivateDocumentCursor {
                position: 2,
                proved_total_count: Some(2),
                key_set: [9; 32],
                store: test_store(),
            }),
            usize::MAX,
        )
        .await;
        assert!(
            r.restarted
                && r.complete
                && r.cursor.position == 2
                && r.cursor.key_set != [9; 32]
                && r.entries.iter().map(|e| e.position).collect::<Vec<_>>() == vec![0, 1]
        );

        let mut partial = identity(ALICE_PHRASE, ALICE, true);
        let enc_key = partial
            .public_keys_mut()
            .remove(&ENCRYPTION_KEY_ID)
            .unwrap();
        let (_m, w) = wallet(ALICE_PHRASE, &partial).await;
        let to_enc = seal(
            ALICE,
            &alice_enc,
            &PrivateDocumentSender::Anonymous,
            &carol_key,
            &hello,
            2,
        );
        serve_page(&w, 0, vec![to_alice(&hello, 1), to_enc], 2).await;
        let first = read_from(&w, None, usize::MAX).await;
        assert_eq!(
            first.entries.iter().map(|e| e.position).collect::<Vec<_>>(),
            vec![0]
        );
        w.identity()
            .write_managed(&Identifier::from(ALICE), |m| {
                m.identity
                    .public_keys_mut()
                    .insert(ENCRYPTION_KEY_ID, enc_key);
            })
            .await
            .unwrap();
        let again = read_from(&w, Some(first.cursor), usize::MAX).await;
        assert!(
            again.restarted
                && again.cursor.key_set != first.cursor.key_set
                && again
                    .entries
                    .iter()
                    .any(|e| e.position == 1 && e.wallet_key_id == ENCRYPTION_KEY_ID)
        );
    }

    #[tokio::test]
    async fn should_refresh_contract_and_handle_cold_or_promoted_private_document_contracts() {
        let alice = identity(ALICE_PHRASE, ALICE, true);
        let carol_key = other_key(0xC0);
        let hello = payload(json!({ "text": "hello Alice" }));

        let newer = contract_at(2);
        let (_m, w) =
            wallet_with(ALICE_PHRASE, &alice, Some(contract()), Some(newer.clone())).await;
        serve_page(
            &w,
            0,
            vec![
                to_alice(
                    &payload_under(&newer, json!({ "text": "hello Alice", "mood": "happy" })),
                    1,
                ),
                to_alice(&payload_under(&newer, json!({ "text": "no" })), 2),
            ],
            2,
        )
        .await;
        let r = read_from(&w, None, usize::MAX).await;
        assert!(
            r.entries[0].properties.as_ref().unwrap().get("mood")
                == Some(&Value::Text("happy".into()))
                && r.entries[1]
                    .properties
                    .as_ref()
                    .unwrap_err()
                    .contains("text")
        );

        let not_for_alice = seal(
            DAVE,
            &other_key(0xD0),
            &PrivateDocumentSender::Anonymous,
            &carol_key,
            &payload(json!({ "text": "for Dave" })),
            1,
        );
        let (_m, unanswered) = wallet_with(ALICE_PHRASE, &alice, Some(contract()), None).await;
        serve_page(&unanswered, 0, vec![not_for_alice.clone()], 1).await;
        let crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        unanswered
            .identity()
            .read_private_document_entries(
                &crypto,
                Identifier::from(CONTRACT_ID),
                TYPE_NAME,
                None,
                usize::MAX,
            )
            .await
            .unwrap_err();

        let (_m, answered) = wallet(ALICE_PHRASE, &alice).await;
        serve_page(&answered, 0, vec![not_for_alice], 1).await;
        let r = read_from(&answered, None, usize::MAX).await;
        assert!(r.entries.is_empty() && r.complete);

        let (_m, cold) = wallet_with(ALICE_PHRASE, &alice, None, Some(contract())).await;
        serve_page(&cold, 0, vec![to_alice(&hello, 1)], 1).await;
        let r = read_from(&cold, None, usize::MAX).await;
        assert!(r.entries.len() == 1 && r.entries[0].properties.is_ok() && r.complete);

        let newest = contract_at(3);
        let (_m, promo) = wallet_on_backend(
            Arc::new(NoPlatformPersistence),
            ALICE_PHRASE,
            &alice,
            HeldContract {
                held: Mutex::new(Some(Arc::new(contract()))),
                promoted: Some(Arc::new(newest.clone())),
            },
            Some(contract_at(2)),
        )
        .await;
        serve_page(
            &promo,
            0,
            vec![to_alice(
                &payload_under(&newest, json!({ "text": "hello Alice", "tag": "new" })),
                1,
            )],
            1,
        )
        .await;
        assert_eq!(
            read_from(&promo, None, usize::MAX).await.entries[0]
                .properties
                .as_ref()
                .unwrap()
                .get("tag"),
            Some(&Value::Text("new".into()))
        );
    }

    #[tokio::test]
    async fn should_report_unscanned_keys_isolate_wallets_and_refuse_invalid_reads() {
        let hello = payload(json!({ "text": "hello Alice" }));

        let mut alice = identity(ALICE_PHRASE, ALICE, true);
        let app_key = other_key(0x33);
        alice.public_keys_mut().insert(
            3,
            key_v0(3, Purpose::DECRYPTION, SecurityLevel::MEDIUM, &app_key),
        );
        let (_m, w) = wallet(ALICE_PHRASE, &alice).await;
        serve_page(
            &w,
            0,
            vec![
                to_alice(&hello, 1),
                seal(
                    ALICE,
                    &app_key,
                    &PrivateDocumentSender::Anonymous,
                    &other_key(0xC0),
                    &hello,
                    2,
                ),
            ],
            2,
        )
        .await;
        let r = read_from(&w, None, usize::MAX).await;
        assert!(
            r.unscanned_keys == vec![(Identifier::from(ALICE), 3)]
                && r.entries
                    .iter()
                    .map(|e| (e.position, e.wallet_key_id))
                    .collect::<Vec<_>>()
                    == vec![(0, DECRYPTION_KEY_ID)]
        );

        let mut alice = identity(ALICE_PHRASE, ALICE, true);
        let far_id: KeyID = 0x8000_0001;
        alice.public_keys_mut().insert(
            far_id,
            key_v0(
                far_id,
                Purpose::DECRYPTION,
                SecurityLevel::MEDIUM,
                &other_key(0x44),
            ),
        );
        let (_m, w) = wallet(ALICE_PHRASE, &alice).await;
        serve_page(&w, 0, vec![to_alice(&hello, 1)], 1).await;
        let crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let r = w
            .identity()
            .read_private_document_entries(
                &crypto,
                Identifier::from(CONTRACT_ID),
                TYPE_NAME,
                None,
                usize::MAX,
            )
            .await
            .unwrap();
        assert!(
            r.unscanned_keys == vec![(Identifier::from(ALICE), far_id)]
                && crypto.public_key_batches.load(Ordering::SeqCst) == 1
        );

        let mut bare = identity(ALICE_PHRASE, ALICE, false);
        let far2: KeyID = 0x8000_0002;
        bare.public_keys_mut().insert(
            far2,
            key_v0(
                far2,
                Purpose::DECRYPTION,
                SecurityLevel::MEDIUM,
                &other_key(0x45),
            ),
        );
        let (_m, w) = wallet(ALICE_PHRASE, &bare).await;
        let crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let r = w
            .identity()
            .read_private_document_entries(
                &crypto,
                Identifier::from(CONTRACT_ID),
                TYPE_NAME,
                None,
                usize::MAX,
            )
            .await
            .unwrap();
        assert!(
            r.unscanned_keys == vec![(Identifier::from(ALICE), far2)]
                && (r.pages_read, r.identities.len(), r.complete) == (0, 0, false)
                && crypto.public_key_batches.load(Ordering::SeqCst) == 0
        );

        let alice = identity(ALICE_PHRASE, ALICE, true);
        let (_m, w) = wallet(ALICE_PHRASE, &alice).await;
        w.identity()
            .write_wallet_info(|info| {
                info.identity_manager
                    .add_identity(
                        identity(BOB_PHRASE, DAVE, true),
                        0,
                        [0xBB; 32],
                        &w.identity().persister,
                    )
                    .unwrap();
            })
            .await
            .unwrap();
        serve_page(&w, 0, vec![to_alice(&hello, 1)], 1).await;
        let r = read_from(&w, None, usize::MAX).await;
        assert!(
            r.identities == vec![Identifier::from(ALICE)]
                && r.unscanned_keys.is_empty()
                && r.entries.len() == 1
        );

        let (_m, w) = wallet(ALICE_PHRASE, &alice).await;
        let crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let bad_cursor = PrivateDocumentCursor {
            position: 3,
            proved_total_count: Some(3),
            key_set: [0; 32],
            store: private_document_store_fingerprint(
                Network::Testnet,
                &Identifier::from(CONTRACT_ID),
                "other",
            ),
        };
        assert!(matches!(
            w.identity()
                .read_private_document_entries(
                    &crypto,
                    Identifier::from(CONTRACT_ID),
                    TYPE_NAME,
                    Some(bad_cursor),
                    usize::MAX
                )
                .await,
            Err(PlatformWalletError::InvalidParameter(_))
        ));
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        assert!(matches!(
            w.identity()
                .read_private_document_entries(
                    &bob_crypto,
                    Identifier::from(CONTRACT_ID),
                    TYPE_NAME,
                    None,
                    usize::MAX
                )
                .await,
            Err(PlatformWalletError::SeedMismatch { .. })
        ));
        assert!(w
            .identity()
            .read_private_document_entries(
                &crypto,
                Identifier::from(CONTRACT_ID),
                "note",
                None,
                usize::MAX
            )
            .await
            .unwrap_err()
            .to_string()
            .contains("declares no private type"));

        let (_m, w_no_keys) = wallet(ALICE_PHRASE, &identity(ALICE_PHRASE, ALICE, false)).await;
        let cursor = PrivateDocumentCursor {
            position: 5,
            proved_total_count: Some(9),
            key_set: PrivateDocumentKeyPaths::default().fingerprint(),
            store: test_store(),
        };
        assert_eq!(
            read_from(&w_no_keys, Some(cursor), usize::MAX).await,
            PrivateDocumentRead {
                cursor,
                ..Default::default()
            }
        );
        let r = read_from(&w_no_keys, None, usize::MAX).await;
        assert_eq!(
            (r.cursor.proved_total_count, r.pages_read, r.complete),
            (None, 0, false)
        );
    }
}
