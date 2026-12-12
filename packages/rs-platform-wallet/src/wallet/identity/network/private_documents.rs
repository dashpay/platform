//! The entries of any private document type (protocol version 15) a wallet's
//! identities can open.
//!
//! A private type's store holds fixed-size entries in the standard private
//! document envelope, each sealed to one key of one identity, and names nobody
//! in the clear. A wallet finds its own by trying every entry: with the keys
//! its identities may be sealed to, and with the outgoing viewing keys they
//! seal with, which recover what they sent.
//! [`IdentityWallet::read_private_document_entries`] reads a store that way,
//! from a [`PrivateDocumentCursor`] the caller keeps, and reads each opened
//! entry's payload against the type's schema.
//!
//! Which keys those are is decided here for every private type
//! ([`PrivateDocumentKeyPaths::add_identity`]), and each is checked to derive
//! its registered key before it is scanned with. DashPay's private contact
//! request sync keeps its own key rule, as its reads gate sends and replies.
//! The keys are derived inside the [`ContactCryptoProvider`], which keeps
//! them.
//!
//! The read keeps nothing: no cursor, no entry. What an entry means, and
//! whether the sender it names wrote it, is its type's rule; DashPay's is in
//! [`DashPayView::sync_private_contact_requests`](super::DashPayView::sync_private_contact_requests).

use std::collections::{BTreeMap, BTreeSet};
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

/// The paths of the keys a wallet's identities read a private document type's
/// store with, for a [`ContactCryptoProvider`] to derive inside the signer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrivateDocumentKeyPaths {
    /// Each identity entries may be sealed to, with the path of each of its
    /// keys an entry may be sealed to, by key id.
    pub recipients: Vec<(Identifier, Vec<(KeyID, DerivationPath)>)>,
    /// Each identity that may have sealed entries, with the id and path of
    /// each of its encryption keys: one outgoing viewing key each.
    pub senders: Vec<(Identifier, KeyID, DerivationPath)>,
}

impl PrivateDocumentKeyPaths {
    /// The scan keys these paths derive to, `derive` deriving the secret key at
    /// a path: for a provider implementation to build inside the signer and
    /// drop there.
    pub fn scan_keys<E>(
        &self,
        derive: impl FnMut(&DerivationPath) -> Result<SecretKey, E>,
    ) -> Result<PrivateDocumentScanKeys, E> {
        PrivateDocumentScanKeys::derive(&self.recipients, &self.senders, derive)
    }

    /// Adds `identity`, held at the HD index `identity_index` of a wallet on
    /// `network`, with the paths of its keys: every key an entry can be sealed
    /// to ([`scanning_key`]) as a recipient key, and every such `ENCRYPTION`
    /// key as a sender's, one outgoing viewing key each. A key whose id names
    /// no hardened slot (`2^31` or above) has no path and is left out, and
    /// reported: the wallet derives no key there. An identity index that
    /// names no hardened slot fails, as it is the wallet's own record.
    pub(super) fn add_identity(
        &mut self,
        network: Network,
        identity_index: u32,
        identity: &Identity,
    ) -> Result<AddedIdentity, PlatformWalletError> {
        let identity_id = identity.id();
        // The identity's own slot: a failure here is the wallet's record, not
        // a key the read can leave out.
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

    /// A fingerprint of these paths: every identity, key id and path, as a
    /// recipient and as a sender. Paths with the same fingerprint open the
    /// same entries, so a position read with one set holds nothing more for
    /// the other.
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

/// Adds `path` to `hasher`, length-prefixed so two paths cannot run together.
fn hash_path(hasher: &mut Sha256, path: &DerivationPath) {
    let path = path.to_string();
    hasher.update((path.len() as u64).to_le_bytes());
    hasher.update(path.as_bytes());
}

/// What [`PrivateDocumentKeyPaths::add_identity`] did with an identity.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct AddedIdentity {
    /// Whether it was added: it has a key, with a path, an entry can be
    /// sealed to.
    pub(super) added: bool,
    /// Its keys an entry can be sealed to whose id names no hardened slot:
    /// they have no path and were left out.
    pub(super) keys_without_slot: Vec<KeyID>,
}

/// Whether `key` is one a private document entry can be sealed to, which a
/// wallet scans a private type's store with: an `ECDSA_SECP256K1` `DECRYPTION`
/// or `ENCRYPTION` key, disabled ones included, as an entry sealed before a
/// key was disabled still opens with it ([`is_private_document_key`], the rule
/// a generic create seals to as well). The rule of this read, for every
/// private type: not the policy for the contact requests DashPay seals, which
/// may change on its own.
fn scanning_key(key: &IdentityPublicKey) -> bool {
    is_private_document_key(key)
}

/// The public key data of each key of the wallet's identities an entry may be
/// sealed to, by identity and key id.
type RegisteredKeys = BTreeMap<(Identifier, KeyID), Vec<u8>>;

/// The keys the wallet's identities read a private document type's store
/// with, before any is checked against its registered key.
struct KeyPathsOfWallet {
    /// The identities with a key that has a path.
    identities: Vec<Identifier>,
    paths: PrivateDocumentKeyPaths,
    registered: RegisteredKeys,
    /// The keys an entry can be sealed to whose id names no slot.
    keys_without_slot: Vec<(Identifier, KeyID)>,
}

/// How many fetched pages a read scans at once, one key derivation for them
/// all: at most the pages in flight.
const PRIVATE_DOCUMENT_SCAN_BATCH_PAGES: usize = MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES;

/// Which way an opened entry went.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PrivateDocumentDirection {
    /// Sealed to a key of one of the wallet's identities, which opened it.
    Received,
    /// Sealed by one of the wallet's identities, whose outgoing viewing key
    /// recovered it.
    Sent,
}

/// An entry of a private document type's store one of the wallet's identities
/// opened or recovered. An entry from one of the wallet's identities to
/// another is read twice, once each way.
#[derive(Clone, Debug, PartialEq)]
pub struct OpenedPrivateDocument {
    /// The entry's position in the store.
    pub position: u64,
    /// The height of the block that appended it.
    pub block_height: u64,
    /// The time of the block that appended it, in milliseconds.
    pub block_time_ms: u64,
    /// Which way it went.
    pub direction: PrivateDocumentDirection,
    /// The wallet's identity that opened it, when received, or whose outgoing
    /// viewing key recovered it, when sent.
    pub wallet_identity_id: Identifier,
    /// That identity's key: the one the entry is sealed to, when received, or
    /// the one the outgoing viewing key is derived from, when sent.
    pub wallet_key_id: KeyID,
    /// The identity the entry is sealed to.
    pub recipient_identity_id: Identifier,
    /// How the entry tells its recipient who wrote it.
    pub auth_mode: PrivateDocumentAuthMode,
    /// The identity and key the entry names as its sender, `None` when it is
    /// anonymous. A claim: this read does not check it against the sender
    /// identity's keys, which is the type's rule to set.
    pub claimed_sender: Option<(Identifier, KeyID)>,
    /// The entry's commitment: two entries with the same one are copies.
    pub commitment: [u8; 32],
    /// The properties its payload holds, decoded and checked against the
    /// type's schema, or why they are refused. The contract is fetched once a
    /// read, before its first page: a refusal of an entry appended after that
    /// fetch may come from a newer version of the type, which a later read
    /// from the store's start reads under the newer contract.
    pub properties: Result<BTreeMap<String, Value>, String>,
}

/// Where reading a private document type's store goes on from: the caller
/// keeps it between reads ([`IdentityWallet::read_private_document_entries`])
/// and hands it back as it got it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PrivateDocumentCursor {
    /// The position the next read starts at.
    pub position: u64,
    /// The largest store size a page proved, in the reads this cursor comes
    /// from; `None` before any page was read. A later page from a node
    /// behind shows an older, smaller store: the store holds at least this
    /// many entries, so a read reaches its end only there.
    pub proved_total_count: Option<u64>,
    /// The fingerprint of the keys those reads scanned with
    /// ([`PrivateDocumentKeyPaths::fingerprint`]). When the wallet's keys no
    /// longer match it, the next read starts over from the store's start:
    /// the positions read before may hold entries the new keys open.
    pub key_set: [u8; 32],
    /// The store those reads read, on its network
    /// ([`private_document_store_fingerprint`]): a cursor is refused by a
    /// read of another store, whose position and size it does not describe.
    pub store: [u8; 32],
}

/// A fingerprint of the store of the private type `document_type_name` of
/// `data_contract_id` on `network`, which a [`PrivateDocumentCursor`] names.
/// The network is named: a system contract such as DashPay has the same id on
/// every network.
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

/// What a read of a private document type's store found for the wallet
/// ([`IdentityWallet::read_private_document_entries`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PrivateDocumentRead {
    /// The wallet's identities the store was read for: those with an HD index
    /// and a key an entry can be sealed to. With none, nothing was read.
    pub identities: Vec<Identifier>,
    /// The entries opened or recovered, in store order; at one position, the
    /// received one first.
    pub entries: Vec<OpenedPrivateDocument>,
    /// Entries that decrypted under one of the wallet's keys but are refused.
    pub rejected: Vec<RejectedPrivateDocumentEntry>,
    /// Keys of the wallet's identities an entry could be sealed to that the
    /// wallet does not derive at their identity key slot, such as a DashPay
    /// Connect application key: the read did not scan with them, so no entry
    /// sealed to them is in it, whether or not the read is complete.
    pub unscanned_keys: Vec<(Identifier, KeyID)>,
    /// The store pages read.
    pub pages_read: usize,
    /// Where to read on from: hand it to the next read.
    pub cursor: PrivateDocumentCursor,
    /// The wallet's keys changed since the cursor the read was given, so it
    /// read from the store's start: its entries replace those of the earlier
    /// reads rather than follow them.
    pub restarted: bool,
    /// Whether the read reached the store's last entry, as large a store as
    /// any page proved, with every key but [`Self::unscanned_keys`]. A later
    /// read from [`Self::cursor`] reads the entries appended since. `false`
    /// with no page read means nothing was read, and reading again changes
    /// nothing until the wallet's keys or the budget do: the page budget was
    /// 0, or no identity has a key the wallet can scan with. See
    /// [`IdentityWallet::read_private_document_entries`] for which of those
    /// reads asked the signer.
    pub complete: bool,
}

/// An entry of a page one of the wallet's identities opened or recovered,
/// before its payload is read.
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
    /// The entry as the read reports it, with `properties` read from its
    /// payload.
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
    /// The paths of the keys the wallet's identities read a private document
    /// type's store with: those of every identity with an HD index, whose keys
    /// the signer can derive, and a key an entry can be sealed to
    /// ([`PrivateDocumentKeyPaths::add_identity`]). With them, the identities
    /// they are of.
    async fn private_document_key_paths(&self) -> Result<KeyPathsOfWallet, PlatformWalletError> {
        let info = self.core.read_info_by_id().await?;
        let mut identities = Vec::new();
        let mut paths = PrivateDocumentKeyPaths::default();
        let mut registered = RegisteredKeys::new();
        let mut keys_without_slot = Vec::new();
        // The identities this wallet owns, not those of another wallet the
        // manager holds or the contacts it observes.
        for managed in info
            .identity_manager
            .wallet_managed_identities(&self.core.wallet_id)
        {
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
            let added = paths.add_identity(self.core.sdk.network, identity_index, identity)?;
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
    }

    /// `paths` with only the keys whose path derives, inside `crypto`, the
    /// public key the identity registered under that key id, and every key of
    /// `registered` left out: one registered from another path, such as a
    /// DashPay Connect application key, derives some other key at its
    /// identity key slot, which would open nothing sealed to it, and one whose
    /// id names no slot has no path at all. They are reported, not scanned
    /// with. An identity left with no key is dropped. The public keys are
    /// derived in one call, so a provider resolves its seed once.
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
                let Some(public_key) = public_keys.next() else {
                    break;
                };
                let derived_key = public_key.public_key.to_compressed();
                let matches = registered
                    .get(&(identity_id, key_id))
                    .and_then(|data| PublicKey::from_slice(data).ok())
                    .is_some_and(|registered| registered.serialize()[..] == derived_key[..]);
                if matches {
                    scanned.insert((identity_id, key_id));
                    kept.push((key_id, path));
                }
            }
            if !kept.is_empty() {
                derived.recipients.push((identity_id, kept));
            }
        }
        let unscanned: Vec<(Identifier, KeyID)> = registered
            .keys()
            .filter(|key| !scanned.contains(key))
            .copied()
            .collect();
        derived.senders = paths
            .senders
            .into_iter()
            .filter(|(identity_id, key_id, _)| scanned.contains(&(*identity_id, *key_id)))
            .collect();
        Ok((derived, unscanned))
    }

    /// The contract `data_contract_id` as the network proves it now, when it is
    /// newer than `held` and still declares `document_type_name` private, and
    /// `None` otherwise. A type can gain optional properties, and a payload
    /// written under the newer type does not read under an older one, which
    /// DPP refuses for the reader to fetch the contract again. The context
    /// provider is given the newer contract, so it verifies the next pages,
    /// and the contract it then holds is returned when it is at least as new
    /// and declares the type: another operation may have given it a newer one
    /// while this fetch ran, and the pages and their payloads are then read
    /// under the same contract.
    async fn newer_private_document_contract(
        &self,
        held: &DataContract,
        data_contract_id: Identifier,
        document_type_name: &str,
    ) -> Result<Option<Arc<DataContract>>, PlatformWalletError> {
        let Some(fetched) = DataContract::fetch(&self.core.sdk, data_contract_id).await? else {
            return Ok(None);
        };
        let declares_type = fetched
            .document_type_for_name(document_type_name)
            .is_ok_and(|document_type| document_type.is_private());
        if fetched.version() <= held.version() || !declares_type {
            return Ok(None);
        }
        let fetched = Arc::new(fetched);
        if let Some(provider) = self.core.sdk.context_provider() {
            provider.register_data_contract(Arc::clone(&fetched));
            let retained = provider
                .get_data_contract(&data_contract_id, self.core.sdk.version())
                .ok()
                .flatten()
                .filter(|retained| {
                    retained.version() >= fetched.version()
                        && retained
                            .document_type_for_name(document_type_name)
                            .is_ok_and(|document_type| document_type.is_private())
                });
            if let Some(retained) = retained {
                return Ok(Some(retained));
            }
        }
        Ok(Some(fetched))
    }

    /// Read the store of the private document type `document_type_name` of
    /// `data_contract_id` for the wallet's identities, at most `max_pages`
    /// proved pages from `from` (the store's start when `None`): the entries
    /// sealed to them, opened, and the entries they sealed, recovered from the
    /// store alone, each with its payload read against the type's schema.
    ///
    /// The keys are derived inside `crypto` and stay there. Nothing is kept:
    /// the caller hands [`PrivateDocumentRead::cursor`] to the next read, and
    /// a store only grows, so a later read from there holds what was appended
    /// since. The cursor carries the largest store size proved so far, so a
    /// later page from a node behind does not end the reading early, and the
    /// keys it was read with: when they changed, the read starts over from the
    /// store's start and says so ([`PrivateDocumentRead::restarted`]). A failed
    /// page fetch fails the read; the caller reads again from the cursor it
    /// had.
    ///
    /// Every read that reads a page fetches the contract once, before the
    /// first page, and reads every payload under the newer of it and the one
    /// held: the type may have gained properties since. It is fetched on every
    /// such read, whatever the pages hold for the wallet, so the requests a
    /// node sees do not show whether an entry opened.
    ///
    /// Each key is scanned with only once the public key its identity key
    /// slot derives inside `crypto` is the one registered: a key registered
    /// from another path, such as a DashPay Connect application key, is left
    /// out and listed in [`PrivateDocumentRead::unscanned_keys`], rather than
    /// scanned with a key that opens nothing sealed to it.
    ///
    /// A cursor of another store is refused with
    /// [`PlatformWalletError::InvalidParameter`].
    ///
    /// An entry's sender is what the entry claims
    /// ([`OpenedPrivateDocument::claimed_sender`]): whether that identity
    /// wrote it is not checked here.
    ///
    /// Refused with [`PlatformWalletError::SeedMismatch`], before any page is
    /// read, when `crypto` does not resolve this wallet's seed: another seed
    /// derives valid but unrelated keys, which open nothing, so the read
    /// would show a store holding nothing for the wallet. Refused with the
    /// SDK's `ProtocolVersionNotActive` below protocol version 15, and when
    /// the contract declares no such private type.
    ///
    /// Two reads read no page. With `max_pages` 0, or no identity holding a
    /// key with a path, it returns before the signer, the seed check, the
    /// protocol version check and any request: its success shows none of
    /// them. When keys have paths but none derives its registered key, it runs
    /// the seed check and the key derivation in the signer first, so it fails
    /// as they fail (a locked resolver, another seed), and then returns before
    /// the protocol version check and any request to the store.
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
        let store = private_document_store_fingerprint(
            self.core.sdk.network,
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
            // Nothing is read, and the signer is not asked: the cursor goes
            // back as it came, with the keys known unscanned without it.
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
            identities: paths
                .recipients
                .iter()
                .map(|(identity_id, _)| *identity_id)
                .collect(),
            unscanned_keys,
            cursor: PrivateDocumentCursor {
                position: start_position,
                // The store's size does not depend on the keys.
                proved_total_count: from.and_then(|cursor| cursor.proved_total_count),
                key_set,
                store,
            },
            restarted,
            ..Default::default()
        };
        if read.identities.is_empty() {
            return Ok(read);
        }
        // The contract the pages are verified against, with the type, which
        // each payload is read against.
        let mut contract = self
            .core
            .sdk
            .fetch_private_document_contract(data_contract_id, document_type_name)
            .await?;
        // Fetched again on every read, whatever opens: a fetch only when a
        // payload is refused would tell the node that the reader opened an
        // entry. Also when the resolver above has just fetched it, on a cold
        // cache: skipping it then would rest on a look at the cache that
        // another operation, or the resolver's own protocol version gate, can
        // change before the resolver looks.
        if let Some(newer) = self
            .newer_private_document_contract(&contract, data_contract_id, document_type_name)
            .await?
        {
            contract = newer;
        }
        ensure_one_private_document_bucket(&contract, data_contract_id, document_type_name)?;
        let platform_version = self.core.sdk.version();

        // The pages are fetched many at once while earlier ones are scanned,
        // in batches of those ready, one key derivation a batch; no more at
        // once than the read takes, so few are fetched only to be dropped.
        let mut batches = std::pin::pin!(self
            .core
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
                .map(|page| (page.start_position, &page.entries))
                .collect();
            let scans = crypto
                .scan_private_document_pages(&paths, data_contract_id, document_type_name, &pages)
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
                // A later page from a node behind shows an older, smaller
                // store: the largest size proved is the store's.
                read.cursor.proved_total_count = Some(
                    read.cursor
                        .proved_total_count
                        .map_or(scan.total_count, |proved| proved.max(scan.total_count)),
                );
                let received = scan.received.iter().map(|received| PageEntry {
                    position: received.position,
                    block_height: received.block_height,
                    block_time_ms: received.block_time_ms,
                    direction: PrivateDocumentDirection::Received,
                    wallet_identity_id: received.recipient_identity_id,
                    wallet_key_id: received.recipient_key_id,
                    entry: &received.entry,
                });
                let sent = scan.sent.iter().map(|sent| PageEntry {
                    position: sent.position,
                    block_height: sent.block_height,
                    block_time_ms: sent.block_time_ms,
                    direction: PrivateDocumentDirection::Sent,
                    wallet_identity_id: sent.sender_identity_id,
                    wallet_key_id: sent.outgoing_key_id,
                    entry: &sent.entry,
                });
                let mut page_entries: Vec<PageEntry> = received.chain(sent).collect();
                // Pages come in store order, so only this page's entries are
                // put in order: the received one first at a position.
                page_entries.sort_by_key(|entry| (entry.position, entry.direction));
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
    }
}

/// Refuses a private type of more than one bucket (protocol version 16): the reader reads one
/// store, bucket 0, and a scan of it alone would report a type spread over buckets as read
/// whole. A type without buckets has bucket 0 alone.
fn ensure_one_private_document_bucket(
    contract: &DataContract,
    data_contract_id: Identifier,
    document_type_name: &str,
) -> Result<(), PlatformWalletError> {
    let buckets = contract
        .document_type_for_name(document_type_name)
        .ok()
        .and_then(|document_type| document_type.private_document())
        .map_or(1, |private_document| private_document.buckets());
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
pub(super) mod tests;
