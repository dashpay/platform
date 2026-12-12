//! The `P2pqkh` addresses of a [`PlatformAddressWallet`]: reading them, and deriving more of
//! them from the wallet's seed.

use std::collections::BTreeSet;

use dash_sdk::platform::FetchMany;
use dash_sdk::query_types::AddressInfo;
use dpp::address_funds::{AddressPublicKey, PlatformAddress};
use dpp::identity::KeyType;
use dpp::version::ProtocolVersion;
use key_wallet::bip32::ExtendedPubKey;
use key_wallet::Network;

use super::book::{P2pqkhAddressBook, P2pqkhAddressEntry, P2pqkhAddressRecord, P2pqkhBalance};
use super::derivation::{
    seed_derives_platform_payment_account, P2pqkhAddressBranch, P2pqkhAddressHash, P2PQKH_KEY_CLASS,
};
use super::signer::P2pqkhSeedSigner;
use crate::changeset::{Merge, PersistenceCapabilities, PlatformAddressChangeSet};
use crate::error::PlatformWalletError;
use crate::wallet::platform_addresses::{address_lookup_batches, PlatformAddressWallet};

/// The protocol version `P2pqkh` addresses exist from
/// ([`PlatformAddress::initial_protocol_version`]).
pub(crate) fn p2pqkh_addresses_since() -> ProtocolVersion {
    PlatformAddress::P2pqkh(P2pqkhAddressHash::default()).initial_protocol_version()
}

impl PlatformAddressWallet {
    /// Every `P2pqkh` address the wallet holds, by account, key type and index, with what
    /// Platform is proven to hold for each as of the last proof the wallet has for it.
    ///
    /// The wallet learns what a `P2pqkh` address holds from its balance sync
    /// ([`sync_balances`](Self::sync_balances)), which covers the addresses listed here,
    /// and from the proofs of its own transitions (a transfer or a funding that touches the
    /// address). A payment from elsewhere shows after the next sync pass.
    ///
    /// The nonce of a state a sync pass wrote is not a proven one: a pass that follows
    /// balance changes learns balances only, and keeps the nonce it started from. A spend
    /// asks Platform for the nonce.
    pub fn p2pqkh_addresses(&self) -> Vec<P2pqkhAddressRecord> {
        self.p2pqkh_book().records().collect()
    }

    /// The credits of the wallet's `P2pqkh` addresses as far as proofs have spoken for them:
    /// the sum of the balances last proven, and how many addresses no proof has spoken for
    /// yet.
    ///
    /// It is what the wallet last saw, not a current total and not a lower bound. An address
    /// in the second count may hold credits the sum leaves out; a proven address may have
    /// been paid since, or spent from by another client of the same seed. See
    /// [`p2pqkh_addresses`](Self::p2pqkh_addresses) for where the proofs come from.
    pub fn p2pqkh_balance(&self) -> P2pqkhBalance {
        self.p2pqkh_book().balance()
    }

    /// Whether `address` is a `P2pqkh` address the wallet holds.
    pub fn holds_p2pqkh_address(&self, address: &PlatformAddress) -> bool {
        self.p2pqkh_book().contains(address)
    }

    /// The `P2pqkh` addresses whose proven state, or whose used marker, the wallet holds and
    /// the store does not: a write of it failed. The wallet writes their rows again with its next write of proven
    /// states, and [`refresh_p2pqkh_addresses`](Self::refresh_p2pqkh_addresses) writes the
    /// rows of the addresses it is given. Until one of them succeeds, a restart shows what
    /// the store held before.
    ///
    /// Empty after a restart: the wallet then holds what the store did. A host that saw
    /// addresses here before it stopped refreshes them.
    pub fn p2pqkh_addresses_awaiting_storage(&self) -> Vec<PlatformAddress> {
        self.p2pqkh_unstored()
            .iter()
            .map(|hash| PlatformAddress::P2pqkh(*hash))
            .collect()
    }

    /// Asks Platform, with a proof, what the named `P2pqkh` addresses of this wallet hold now,
    /// records the answer in the address book and stores it. Returns what was recorded.
    ///
    /// For a host that knows an address needs looking at: one whose proven balance did not
    /// reach the store before the wallet restarted
    /// ([`p2pqkh_addresses_awaiting_storage`](Self::p2pqkh_addresses_awaiting_storage) names
    /// them while the wallet runs), one a transition of another part of the wallet paid
    /// without telling the address book, one it handed out and expects a payment at, or the
    /// addresses of a wallet after a reset. The balance sync
    /// ([`sync_balances`](Self::sync_balances)) covers these addresses too, and asks a node
    /// for less: a scan asks for the parts of the address tree the wallet's addresses lie
    /// in, each a part of at least `min_privacy_count` addresses where the tree has one
    /// that large, and so shows a node which parts interest the wallet, not which
    /// addresses. This is for a host that does not want to wait for its next pass.
    ///
    /// The wallet never calls this itself. It names exactly the addresses passed, and no
    /// others, to the node it asks: that node learns that they belong together. The answer
    /// is recorded by the rule every proven state is
    /// ([`reconcile_address_infos`](Self::reconcile_address_infos)): the later height
    /// stands, so an answer from a node that lags the wallet's own last proof changes
    /// nothing. An address the proof shows no state for holds nothing.
    ///
    /// The row of every address named is written, also when the answer is what the wallet
    /// already held: a state the wallet holds and the store does not is how an address
    /// comes to need this call.
    ///
    /// More addresses than a node answers for in one query are asked for in several, each
    /// recorded as it arrives.
    ///
    /// # Errors
    /// - [`PlatformWalletError::AddressOperation`] when one of `addresses` is not a `P2pqkh`
    ///   address this wallet holds, or while the wallet's `P2pqkh` addresses are dormant
    ///   ([`Self::p2pqkh_addresses_active`]): a node of a network without the address type
    ///   refuses a lookup that names one. No address is looked up then.
    /// - The SDK's error when a lookup fails. What earlier lookups of the call returned
    ///   stays recorded.
    /// - [`PlatformWalletError::WalletNotFound`] when the wallet was removed, or is being
    ///   removed, by the time an answer arrived. Nothing of that answer was recorded or
    ///   stored.
    /// - [`PlatformWalletError::Persistence`] when an answer was recorded in the wallet but
    ///   could not be stored. The wallet holds it until it restarts; call again once the
    ///   store takes writes.
    pub async fn refresh_p2pqkh_addresses(
        &self,
        addresses: impl IntoIterator<Item = PlatformAddress>,
    ) -> Result<PlatformAddressChangeSet, PlatformWalletError> {
        let addresses: BTreeSet<PlatformAddress> = addresses.into_iter().collect();
        if let Some(foreign) = addresses
            .iter()
            .find(|address| !self.holds_p2pqkh_address(address))
        {
            return Err(PlatformWalletError::AddressOperation(format!(
                "{foreign} is not a P2PQKH address this wallet holds; no address was looked up"
            )));
        }
        // Nothing to look up asks nothing, of the network's version either.
        if addresses.is_empty() {
            return Ok(PlatformAddressChangeSet::default());
        }
        self.require_p2pqkh_addresses_active("no P2PQKH address was looked up")
            .await?;

        let lookup_limit = self.sdk.version().drive_abci.query.max_returned_elements as usize;
        let mut recorded = PlatformAddressChangeSet::default();
        let mut stored = true;
        for batch in address_lookup_batches(addresses, lookup_limit) {
            let looked_up: Vec<_> = batch
                .iter()
                .filter_map(|address| match address {
                    PlatformAddress::P2pqkh(hash) => Some(*hash),
                    _ => None,
                })
                .collect();
            let (address_infos, metadata) =
                AddressInfo::fetch_many_with_metadata(self.sdk.as_ref(), batch, None).await?;
            // Their rows are written whatever the answer changes in the book. The
            // reconciliation marks them, once it knows the wallet is still registered: a
            // lookup that fails, or a wallet that is gone, records nothing and leaves no
            // address reported as awaiting storage.
            // A wallet removed while the lookup was on its way recorded and
            // stored nothing: that is not a store that failed.
            let (changeset, persisted) = self
                .try_reconcile_address_infos(
                    &address_infos,
                    metadata.height,
                    "refresh of P2PQKH addresses",
                    &looked_up,
                )
                .await
                .map_err(|_| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            recorded.merge(changeset);
            stored &= persisted;
        }
        if !stored {
            return Err(PlatformWalletError::Persistence(
                "the balances Platform proved for the P2PQKH addresses were recorded in the \
                 wallet but could not be stored; refresh them again once the store takes writes"
                    .to_string(),
            ));
        }
        Ok(recorded)
    }

    /// Whether the wallet uses its `P2pqkh` addresses on the network it is on: the network has
    /// the address type, which exists from a protocol version
    /// ([`PlatformAddress::initial_protocol_version`]), and the wallet's SDK can build what
    /// names one (`Sdk::can_use_protocol_version`).
    ///
    /// The wallet may hold such addresses on any network: it derives them from its seed, with
    /// no question to the network, when it is registered and whenever it is handed the seed
    /// ([`derive_p2pqkh_addresses`](Self::derive_p2pqkh_addresses)). While this is `false`
    /// no receive address is offered, no lookup names one and no transfer spends from or pays to
    /// one. The balance sync goes by the network alone: it leaves them out while the network
    /// is below the version, and covers them from then on, also with an SDK pinned below it. A node of a network
    /// without the type refuses a request that names such an address, and credits sent to one
    /// could not arrive. Once the network has the type they are used with no seed and no call
    /// of the host's: the next sync pass scans for them.
    ///
    /// `false` when the SDK is pinned below the version, or a verified answer shows the
    /// network below it. One proved query is asked when nothing shows the network's version
    /// yet, and an answer below the version stands until the epoch it proved can have ended.
    /// `true` is no proof that the network has the type: an SDK that can verify no answer (one
    /// without a context provider) is shown nothing and gets `true`.
    ///
    /// # Errors
    /// The SDK's error when the network had to be asked and the query failed. It is not taken
    /// as a network without the type.
    pub async fn p2pqkh_addresses_active(&self) -> Result<bool, PlatformWalletError> {
        Ok(self
            .sdk
            .can_use_protocol_version(p2pqkh_addresses_since())
            .await?)
    }

    /// Whether the network the wallet is on has `P2pqkh` addresses, whatever this SDK can
    /// build: `false` only when a verified answer shows the network below the version they
    /// exist from (`Sdk::network_proven_below`, which asks an SDK pinned below the version
    /// too). It is what the balance sync goes by, as reading what the network holds at an
    /// address needs nothing built.
    ///
    /// # Errors
    /// The SDK's error when the network had to be asked and the query failed.
    pub(crate) async fn p2pqkh_addresses_on_network(&self) -> Result<bool, PlatformWalletError> {
        Ok(!self
            .sdk
            .network_proven_below(p2pqkh_addresses_since())
            .await?)
    }

    /// Refuses `operation` unless the wallet uses its `P2pqkh` addresses on the network it is
    /// on ([`Self::p2pqkh_addresses_active`]).
    ///
    /// # Errors
    /// [`PlatformWalletError::AddressOperation`] while they are dormant, and the SDK's error
    /// when the network's version could not be asked.
    pub(crate) async fn require_p2pqkh_addresses_active(
        &self,
        operation: &str,
    ) -> Result<(), PlatformWalletError> {
        if self.p2pqkh_addresses_active().await? {
            return Ok(());
        }
        Err(PlatformWalletError::AddressOperation(format!(
            "{operation}: P2PQKH addresses exist from protocol version {}, which the network \
             does not run yet or this SDK is pinned below",
            p2pqkh_addresses_since()
        )))
    }

    /// The `P2pqkh` address of `key_type` to receive at next in `account_index`: the lowest
    /// derived one that is not known to have held credits.
    ///
    /// Nothing is derived here, so the wallet does not need its seed.
    ///
    /// An address is offered only by the wallet registered under its id now. A handle kept
    /// past the wallet's removal, or past a wallet registered again under the same id, holds
    /// addresses the registered wallet may not watch: a payment to one of them would go
    /// unseen.
    ///
    /// # Errors
    /// - [`PlatformWalletError::AddressOperation`] while the wallet's `P2pqkh` addresses are
    ///   dormant ([`Self::p2pqkh_addresses_active`]): the network does not have the address
    ///   type yet, and credits sent to such an address could not arrive. Handing the wallet
    ///   its seed does not lift it.
    /// - [`PlatformWalletError::AddressNotFound`] when the wallet holds no unused address of
    ///   the key type in the account: none is derived yet, or every derived one is used. Hand
    ///   the wallet its seed ([`Self::derive_p2pqkh_addresses`]) and ask again.
    /// - The SDK's error when the network's version could not be asked.
    /// - [`PlatformWalletError::WalletNotFound`] when the wallet is no longer the one
    ///   registered under its id.
    pub async fn p2pqkh_receive_address(
        &self,
        account_index: u32,
        key_type: KeyType,
    ) -> Result<PlatformAddress, PlatformWalletError> {
        // A handle of a wallet that is no longer registered is told so first, with no
        // question to the network. The guard is not held across that question, so the
        // check is made again below, under the guard the book is read under.
        if !self.is_registered(&*self.wallet_manager.read().await) {
            return Err(PlatformWalletError::WalletNotFound(hex::encode(
                self.wallet_id,
            )));
        }
        self.require_p2pqkh_addresses_active("no P2PQKH receive address is offered")
            .await?;
        // Held across the read of the book: a removal needs the write side.
        let wm = self.wallet_manager.read().await;
        if !self.is_registered(&wm) {
            return Err(PlatformWalletError::WalletNotFound(hex::encode(
                self.wallet_id,
            )));
        }
        self.p2pqkh_book()
            .first_unused(P2pqkhAddressBranch::new(account_index, key_type))
            .map(|record| record.address())
            .ok_or_else(|| {
                PlatformWalletError::AddressNotFound(format!(
                    "the wallet holds no unused {key_type} P2PQKH address in platform payment \
                     account {account_index}; it derives more when it is handed its seed"
                ))
            })
    }

    /// How many `P2pqkh` addresses of `key_type` the wallet should hold and does not: the
    /// addresses [`Self::derive_p2pqkh_addresses`] would derive. Above zero, the wallet needs
    /// its seed to offer a receive address or to find what its further addresses hold.
    ///
    /// The count does not depend on the network's protocol version: a wallet on a network
    /// that does not have the address type yet lacks the same addresses, and may be handed
    /// its seed for them ahead of time ([`Self::p2pqkh_addresses_active`]).
    ///
    /// # Errors
    /// - [`PlatformWalletError::Persistence`] when the wallet's backend does not store
    ///   `P2pqkh` addresses ([`PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES`]): the
    ///   wallet holds none there and
    ///   [`derive_p2pqkh_addresses`](Self::derive_p2pqkh_addresses) would refuse the seed.
    /// - [`PlatformWalletError::KeyDerivation`] when `key_type` is not one a `P2pqkh` address
    ///   may use: a seed would derive nothing of it.
    /// - [`PlatformWalletError::AccountNotFound`] when the wallet has no platform payment
    ///   account: it takes no seed, and has nowhere to derive an address in.
    /// - [`PlatformWalletError::WalletNotFound`] when the wallet is gone from the manager.
    pub async fn p2pqkh_addresses_to_derive(
        &self,
        key_type: KeyType,
    ) -> Result<usize, PlatformWalletError> {
        // Asked before a host goes for the seed: on a backend that stores no such address
        // there is nothing a seed could be used for.
        self.require_p2pqkh_address_storage()?;
        if !AddressPublicKey::is_allowed_key_type(key_type) {
            return Err(PlatformWalletError::KeyDerivation(format!(
                "{key_type} is not a key type a P2PQKH address may use"
            )));
        }
        let (_, accounts) = self.platform_payment_accounts().await?;
        self.require_a_platform_payment_account(&accounts)?;
        let branches = self.p2pqkh_branches(key_type, &accounts);
        let book = self.p2pqkh_book();
        Ok(branches
            .iter()
            .map(|branch| book.missing_indexes(*branch).len())
            .sum())
    }

    /// Derives, from the wallet's BIP39 `seed`, the `P2pqkh` addresses of `key_type` the
    /// wallet should hold and does not, records them and returns them: in each platform
    /// payment account, every address up to the gap limit past the highest used one. A branch
    /// of another key type the wallet already holds addresses of is completed too.
    ///
    /// The wallet keeps no seed once it is registered, and these addresses derive from the
    /// seed alone, so this is how it comes by more of them: its host calls it whenever it has
    /// the seed at hand, at unlock or before a spend. An address derived here has no proven
    /// state yet.
    ///
    /// Nothing is asked of the network, whatever protocol version it runs: on one that does
    /// not have the address type yet the addresses derived here are held and stored, and stay
    /// dormant until it does ([`Self::p2pqkh_addresses_active`]).
    ///
    /// Derivation runs outside the wallet's locks. The new addresses are stored, and
    /// committed to disk on a backend that buffers its writes, before the wallet holds them:
    /// when that fails, the call fails, the wallet holds none of them and offers none, and
    /// the same call derives and stores them again. An address
    /// is therefore never shown to be received at while no stored row would make a restarted
    /// wallet watch it.
    ///
    /// # Errors
    /// - [`PlatformWalletError::SeedMismatch`] when `seed` is not the seed of this wallet:
    ///   it does not derive the key of one of the wallet's platform payment accounts. Nothing
    ///   is derived from it.
    /// - [`PlatformWalletError::KeyDerivation`] when `key_type` is not one a `P2pqkh` address
    ///   may use.
    /// - [`PlatformWalletError::AddressOperation`] when a derived address disagrees with one
    ///   the wallet holds.
    /// - [`PlatformWalletError::PersisterStore`] or [`PlatformWalletError::PersisterFlush`]
    ///   when the new addresses could not be stored and committed.
    /// - [`PlatformWalletError::Persistence`] when the wallet's backend does not store
    ///   `P2pqkh` addresses at all
    ///   ([`PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES`]).
    /// - [`PlatformWalletError::AccountNotFound`] when the wallet has no platform payment
    ///   account, and so nothing to check the seed against or to derive an address in.
    /// - [`PlatformWalletError::WalletNotFound`] when the wallet is gone from the manager.
    pub async fn derive_p2pqkh_addresses(
        &self,
        seed: &[u8; 64],
        key_type: KeyType,
    ) -> Result<Vec<P2pqkhAddressRecord>, PlatformWalletError> {
        self.require_p2pqkh_address_storage()?;
        let (network, accounts) = self.platform_payment_accounts().await?;
        self.refuse_a_seed_of_another_wallet(seed, network, &accounts)?;

        let branches = self.p2pqkh_branches(key_type, &accounts);
        // Read the book, derive with no lock held, then write: key generation is the slow
        // part, and a reconciliation that ends meanwhile must not wait for it.
        let book: P2pqkhAddressBook = self.p2pqkh_book().clone();
        let derived = book.derive_missing(seed, network, &branches)?;

        // First against the copy: which of them are new, and none disagrees with an address
        // the wallet holds. Nothing is stored for a set that cannot be held.
        let mut checked = book;
        let mut records = Vec::new();
        for (slot, hash) in derived {
            if checked.insert_derived(slot, hash)? {
                records.push(P2pqkhAddressRecord {
                    slot,
                    hash,
                    funds: None,
                    used: false,
                });
            }
        }
        if records.is_empty() {
            return Ok(records);
        }

        // Stored, on disk, and only then held: a store that only buffers what it is given
        // is flushed here, so an address the wallet offers is one a restart finds.
        let changeset = PlatformAddressChangeSet {
            p2pqkh_addresses: records
                .iter()
                .map(|record| P2pqkhAddressEntry {
                    wallet_id: self.wallet_id,
                    slot: record.slot,
                    hash: record.hash,
                    funds: None,
                    used: false,
                })
                .collect(),
            ..Default::default()
        };
        // For the wallet that is registered under the id now, and no other: the lock is
        // held from the check through the store (`PlatformAddressWallet::is_registered`).
        let wm = self.wallet_manager.read().await;
        self.store_registered(&wm, |persister| persister.store_durably(changeset.into()))
            .map_err(|_| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?
            .map_err(|not_durable| self.persister.classify_not_durable(not_durable))?;
        drop(wm);

        let mut book = self.p2pqkh_book_mut();
        for record in &records {
            // A call that ran beside this one may have recorded the same addresses: that is
            // no disagreement.
            book.insert_derived(record.slot, record.hash)?;
        }
        Ok(records)
    }

    /// Takes the `P2pqkh` entries of a replayed changeset into the book, each by the rule a
    /// stored address is restored by ([`P2pqkhAddressBook::restore`]): a later proven state
    /// the wallet holds stands. An entry of another wallet, or one that disagrees with an
    /// address the wallet holds, is left out. Returns how many were left out.
    pub(crate) fn apply_p2pqkh_entries(&self, entries: &[P2pqkhAddressEntry]) -> usize {
        // On a backend that stores no such address the wallet holds none, replayed ones
        // included: it would show them now and no longer watch them after a restart.
        let stores_them = self.persister.persists_p2pqkh_addresses();
        let mut book = self.p2pqkh_book_mut();
        let left_out = entries
            .iter()
            .filter(|entry| {
                !stores_them
                    || entry.wallet_id != self.wallet_id
                    || !book.restore(entry.slot, entry.hash, entry.funds, entry.used)
            })
            .count();
        if left_out > 0 {
            tracing::error!(
                wallet_id = %hex::encode(self.wallet_id),
                left_out,
                "replayed P2PQKH addresses name another wallet, disagree with the ones the \
                 wallet holds, or the wallet's backend does not store such addresses; they \
                 were left out"
            );
        }
        left_out
    }

    /// Refuses unless the wallet's backend stores and restores `P2pqkh` addresses
    /// ([`PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES`]). An address the backend does
    /// not store is one a restarted wallet no longer watches: on such a backend the wallet
    /// holds none, and takes no seed to derive any.
    fn require_p2pqkh_address_storage(&self) -> Result<(), PlatformWalletError> {
        if self.persister.persists_p2pqkh_addresses() {
            return Ok(());
        }
        Err(PlatformWalletError::Persistence(format!(
            "holding P2PQKH addresses requires persistence capabilities {:?}",
            PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES.names()
        )))
    }

    /// Refuses a wallet with none of `accounts`, its platform payment accounts: it has
    /// nowhere to hold a `P2pqkh` address in, and nothing to check a seed against.
    fn require_a_platform_payment_account(
        &self,
        accounts: &[(u32, ExtendedPubKey)],
    ) -> Result<(), PlatformWalletError> {
        if accounts.is_empty() {
            return Err(PlatformWalletError::AccountNotFound(format!(
                "wallet {} has no platform payment account to hold P2PQKH addresses in",
                hex::encode(self.wallet_id)
            )));
        }
        Ok(())
    }

    /// Refuses `seed` unless it derives the key of every one of `accounts`, the wallet's
    /// platform payment accounts: the check in front of everything derived from a seed the
    /// wallet is handed.
    ///
    /// # Errors
    /// [`PlatformWalletError::SeedMismatch`] for a seed that does not derive one of them, and
    /// [`PlatformWalletError::AccountNotFound`] for a wallet with no such account: with
    /// nothing to check a seed against, no seed is taken.
    fn refuse_a_seed_of_another_wallet(
        &self,
        seed: &[u8; 64],
        network: Network,
        accounts: &[(u32, ExtendedPubKey)],
    ) -> Result<(), PlatformWalletError> {
        self.require_a_platform_payment_account(accounts)?;
        for (account_index, account_xpub) in accounts {
            if !seed_derives_platform_payment_account(
                seed,
                network,
                *account_index,
                P2PQKH_KEY_CLASS,
                account_xpub,
            )? {
                return Err(PlatformWalletError::SeedMismatch {
                    wallet_id: hex::encode(self.wallet_id),
                });
            }
        }
        Ok(())
    }

    /// A signer for the `P2pqkh` addresses the wallet holds now, with keys derived from its
    /// BIP39 `seed`: the address signer of a transfer, a withdrawal or an identity funding
    /// that spends from them ([`P2pqkhSeedSigner`]). It signs the witness that carries the
    /// public key and does not ask to have it stored.
    ///
    /// The signer keeps a copy of the seed, wiped when it is dropped: build it for the spend
    /// and drop it after. It signs for the addresses held when it was built, so derive first
    /// ([`Self::derive_p2pqkh_addresses`]) and build after.
    ///
    /// For a spend from addresses of both kinds, put it in front of the wallet's other
    /// address signer with [`WithP2pqkhSigner`](super::signer::WithP2pqkhSigner).
    ///
    /// Handed to a transfer with [`InputSelection::Auto`](super::super::InputSelection::Auto),
    /// it makes every address it signs for a candidate, and the transfer then asks Platform
    /// for the balance of each of them by name, the unused ones included.
    ///
    /// # Errors
    /// - [`PlatformWalletError::SeedMismatch`] when `seed` is not the seed of this wallet.
    /// - [`PlatformWalletError::AccountNotFound`] when the wallet has no platform payment
    ///   account: there is nothing to check the seed against, so no seed is taken.
    /// - [`PlatformWalletError::WalletNotFound`] when the wallet is gone from the manager.
    pub async fn p2pqkh_signer(
        &self,
        seed: &[u8; 64],
    ) -> Result<P2pqkhSeedSigner, PlatformWalletError> {
        let (network, accounts) = self.platform_payment_accounts().await?;
        self.refuse_a_seed_of_another_wallet(seed, network, &accounts)?;
        Ok(P2pqkhSeedSigner::new(seed, network, &self.p2pqkh_book()))
    }

    /// Hands the wallet the `P2pqkh` addresses derived for it while it still held its seed,
    /// at registration.
    pub(crate) fn hold_p2pqkh_addresses(&self, derived: &P2pqkhAddressBook) {
        let left_out = self.p2pqkh_book_mut().restore_from(derived);
        if left_out > 0 {
            tracing::error!(
                wallet_id = %hex::encode(self.wallet_id),
                left_out,
                "P2PQKH addresses derived at registration disagree with the ones the wallet \
                 holds; they were left out"
            );
        }
    }

    /// The wallet's network, which decides the coin type its addresses derive under, and its
    /// platform payment accounts in the key class its `P2pqkh` addresses are derived in, with
    /// the extended public key of each.
    async fn platform_payment_accounts(
        &self,
    ) -> Result<(Network, Vec<(u32, ExtendedPubKey)>), PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        let wallet = wm.get_wallet(&self.wallet_id).ok_or_else(|| {
            PlatformWalletError::WalletNotFound(format!(
                "Wallet {} not found in wallet manager",
                hex::encode(self.wallet_id)
            ))
        })?;
        let accounts = wallet
            .accounts
            .platform_payment_accounts
            .iter()
            .filter(|(key, _)| key.key_class.get() == P2PQKH_KEY_CLASS)
            .map(|(key, account)| (key.account.get(), account.account_xpub))
            .collect();
        Ok((wallet.network, accounts))
    }

    /// The branches to keep complete: `key_type` in each of `accounts`, and every branch of
    /// those accounts the book already holds addresses of.
    fn p2pqkh_branches(
        &self,
        key_type: KeyType,
        accounts: &[(u32, ExtendedPubKey)],
    ) -> Vec<P2pqkhAddressBranch> {
        let mut branches: BTreeSet<P2pqkhAddressBranch> = accounts
            .iter()
            .map(|(account_index, _)| P2pqkhAddressBranch::new(*account_index, key_type))
            .collect();
        branches.extend(self.p2pqkh_book().branches().filter(|branch| {
            accounts
                .iter()
                .any(|(account_index, _)| *account_index == branch.account_index)
        }));
        branches.into_iter().collect()
    }
}
