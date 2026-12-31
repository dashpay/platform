//! The `P2pqkh` addresses of a [`PlatformAddressWallet`]: reading them, and deriving more of
//! them from the wallet's seed.

use crate::WalletResult;
use std::collections::{BTreeMap, BTreeSet};

use dash_sdk::platform::query::ProtocolRequirement;
use dash_sdk::platform::FetchMany;
use dash_sdk::query_types::AddressInfo;
use dpp::address_funds::{
    AddressFundsFeeStrategy, AddressFundsFeeStrategyStep, AddressPublicKey, PlatformAddress,
};
use dpp::fee::Credits;
use dpp::identity::core_script::CoreScript;
use dpp::identity::signer::Signer;
use dpp::identity::KeyType;
use dpp::version::ProtocolVersion;
use key_wallet::bip32::ExtendedPubKey;
use key_wallet::Network;
use zeroize::Zeroizing;

use super::book::{P2pqkhAddressBook, P2pqkhAddressEntry, P2pqkhAddressRecord, P2pqkhBalance};
use super::derivation::{
    seed_derives_platform_payment_account, P2pqkhAddressBranch, P2pqkhAddressHash, P2PQKH_KEY_CLASS,
};
use super::registered_signer::RegisteredSigner;
use super::signer::{HeldP2pqkhAddresses, P2pqkhSeedSigner, WithP2pqkhSigner};
use crate::changeset::{Merge, PlatformAddressChangeSet};
use crate::error::PlatformWalletError;
use crate::wallet::platform_addresses::transfer::amount_selection_is_withdrawal_only;
use crate::wallet::platform_addresses::{
    address_lookup_batches, InputSelection, PlatformAddressWallet, TransferPreflight,
    WithdrawalPlan,
};
use crate::write_evidence::Written;

/// The protocol version `P2pqkh` addresses exist from
/// ([`PlatformAddress::initial_protocol_version`]).
pub(crate) fn p2pqkh_addresses_since() -> ProtocolVersion {
    PlatformAddress::P2pqkh(P2pqkhAddressHash::default()).initial_protocol_version()
}

impl PlatformAddressWallet {
    /// Every `P2pqkh` address the wallet holds, by account, key type and index, with what
    /// Platform is proven to hold for each as of the last proof the wallet has for it.
    pub fn p2pqkh_addresses(&self) -> Vec<P2pqkhAddressRecord> {
        self.p2pqkh_book().records().collect()
    }

    /// The credits of the wallet's `P2pqkh` addresses as far as proofs have spoken for them: the
    /// sum of the balances last proven, and how many addresses no proof has spoken for yet.
    pub fn p2pqkh_balance(&self) -> P2pqkhBalance {
        self.p2pqkh_book().balance()
    }

    /// Whether `address` is a `P2pqkh` address the wallet holds.
    pub fn holds_p2pqkh_address(&self, address: &PlatformAddress) -> bool {
        self.p2pqkh_book().contains(address)
    }

    /// The `P2pqkh` addresses whose proven state, or whose used marker, the wallet holds and
    /// the store does not: a write of it failed.
    pub fn p2pqkh_addresses_awaiting_storage(&self) -> Vec<PlatformAddress> {
        self.p2pqkh_unstored()
            .iter()
            .map(|hash| PlatformAddress::P2pqkh(*hash))
            .collect()
    }

    /// Asks Platform, with a proof, what the named `P2pqkh` addresses of this wallet hold now,
    /// records the answer in the address book and stores it. Returns what was recorded.
    ///
    /// For a host that knows an address needs looking at: one whose proven balance did not reach
    /// the store before the wallet restarted
    /// ([`p2pqkh_addresses_awaiting_storage`](Self::p2pqkh_addresses_awaiting_storage) names them
    /// while the wallet runs), one a transition of another part of the wallet paid without telling
    /// the address book, one it handed out and expects a payment at, or the addresses of a wallet
    /// after a reset. The balance sync ([`sync_balances`](Self::sync_balances)) covers these
    /// addresses too, and asks a node for less: a scan asks for the parts of the address tree the
    /// wallet's addresses lie in, each a part of at least `min_privacy_count` addresses where the
    /// tree has one that large, and so shows a node which parts interest the wallet, not which
    /// addresses. This is for a host that does not want to wait for its next pass.
    ///
    /// The wallet never calls this itself. It names exactly the addresses passed, and no others, to
    /// the node it asks: that node learns that they belong together. The answer is recorded by the
    /// rule every proven state is ([`reconcile_address_infos`](Self::reconcile_address_infos)): the
    /// later height stands, so an answer from a node that lags the wallet's own last proof changes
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
    ///   address this wallet holds. No address is looked up then.
    /// - The SDK's `ProtocolVersionNotActive` while the wallet's `P2pqkh` addresses are dormant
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
    ) -> WalletResult<PlatformAddressChangeSet> {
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
        self.require_p2pqkh_addresses_active(
            "no P2PQKH address was looked up",
            "get_addresses_infos",
            "looking up a P2PQKH address",
        )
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
    pub async fn p2pqkh_addresses_active(&self) -> WalletResult<bool> {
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
    pub(crate) async fn p2pqkh_addresses_on_network(&self) -> WalletResult<bool> {
        Ok(!self
            .sdk
            .network_proven_below(p2pqkh_addresses_since())
            .await?)
    }

    /// Refuses `operation` unless the wallet uses its `P2pqkh` addresses on the network it is
    /// on ([`Self::p2pqkh_addresses_active`]). The refusal names `method`, the request
    /// `operation` would make of a node, and `feature`, what it needs the address type for.
    ///
    /// # Errors
    /// The SDK's `ProtocolVersionNotActive` while they are dormant: nothing was sent
    /// (`NotSent`), and it tells a network below the version apart from an SDK pinned below
    /// it. The SDK's error when the network's version could not be asked, refused before
    /// dispatch: nothing was sent then either.
    pub(crate) async fn require_p2pqkh_addresses_active(
        &self,
        operation: &str,
        method: &'static str,
        feature: &'static str,
    ) -> WalletResult<()> {
        // Every failure here comes before `operation` builds anything, so none of them may be
        // classed as possibly sent: a query that could not reach a node is refused before
        // dispatch too.
        if self
            .p2pqkh_addresses_active()
            .await
            .map_err(PlatformWalletError::before_dispatch)?
        {
            return Ok(());
        }
        self.sdk
            .ensure_protocol_requirement(ProtocolRequirement {
                protocol_version: p2pqkh_addresses_since(),
                method,
                feature: Some(feature),
            })
            .await
            .map_err(|error| PlatformWalletError::from(error).before_dispatch())?;
        // Not refused: the network reached the version since it was asked.
        if self
            .p2pqkh_addresses_active()
            .await
            .map_err(PlatformWalletError::before_dispatch)?
        {
            return Ok(());
        }
        Err(PlatformWalletError::AddressOperation(format!(
            "{operation}: P2PQKH addresses exist from protocol version {}, which the network \
             does not run yet or this SDK is pinned below",
            p2pqkh_addresses_since()
        ))
        .before_dispatch())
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
    /// - The SDK's `ProtocolVersionNotActive` while the wallet's `P2pqkh` addresses are
    ///   dormant ([`Self::p2pqkh_addresses_active`]): the network does not have the address
    ///   type yet, or this SDK is pinned below it, and credits sent to such an address could
    ///   not arrive. Handing the wallet its seed does not lift it.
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
    ) -> WalletResult<PlatformAddress> {
        // A handle of a wallet that is no longer registered is told so first, with no
        // question to the network. The guard is not held across that question, so the
        // check is made again below, under the guard the book is read under.
        drop(self.ledger.read().await?);
        self.require_p2pqkh_addresses_active(
            "no P2PQKH receive address is offered",
            "broadcast_state_transition",
            "receiving at a P2PQKH address",
        )
        .await?;
        let _registered = self.ledger.read().await?;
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
    /// its seed to offer a receive address or to find what its further addresses hold, and
    /// the credits it shows for these addresses may be a part of what it owns.
    ///
    /// The count does not depend on the network's protocol version: a wallet on a network
    /// that does not have the address type yet lacks the same addresses, and may be handed
    /// its seed for them ahead of time ([`Self::p2pqkh_addresses_active`]).
    ///
    /// # Errors
    /// - [`PlatformWalletError::P2pqkhAddressStorageUnsupported`] when the wallet's backend
    ///   does not store `P2pqkh` addresses: the wallet holds none there and
    ///   [`derive_p2pqkh_addresses`](Self::derive_p2pqkh_addresses) would refuse the seed.
    /// - [`PlatformWalletError::KeyDerivation`] when `key_type` is not one a `P2pqkh` address
    ///   may use: a seed would derive nothing of it.
    /// - [`PlatformWalletError::AccountNotFound`] when the wallet has no platform payment
    ///   account: it takes no seed, and has nowhere to derive an address in.
    /// - [`PlatformWalletError::WalletNotFound`] when the wallet is gone from the manager.
    pub async fn p2pqkh_addresses_to_derive(&self, key_type: KeyType) -> WalletResult<usize> {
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
    /// The wallet keeps no seed once it is registered, and these addresses derive from the seed
    /// alone, so this is how it comes by more of them. An address derived here has no proven state
    /// yet, and only a balance pass shows whether it was used and calls for further ones. A host
    /// does not make that round itself: when a wallet is restored and when it is unlocked it calls
    /// `PlatformAddressSyncManager::discover_p2pqkh_addresses`, which derives and looks until
    /// nothing is missing. This call is for a host that needs an address now, as before it shows
    /// one to receive at.
    ///
    /// Nothing is asked of the network, whatever protocol version it runs: on one that does
    /// not have the address type yet the addresses derived here are held and stored, and stay
    /// dormant until it does ([`Self::p2pqkh_addresses_active`]).
    ///
    /// Derivation runs outside the wallet's locks. The new addresses are stored before the wallet
    /// holds them: when that fails, the call fails, the wallet holds none of them and offers none,
    /// and the same call derives and stores them again. An address is therefore never shown to be
    /// received at while no stored row would make a restarted wallet watch it.
    ///
    /// # Errors
    /// - [`PlatformWalletError::SeedMismatch`] when `seed` is not the seed of this wallet:
    ///   it does not derive the key of one of the wallet's platform payment accounts. Nothing
    ///   is derived from it.
    /// - [`PlatformWalletError::KeyDerivation`] when `key_type` is not one a `P2pqkh` address
    ///   may use.
    /// - [`PlatformWalletError::AddressOperation`] when a derived address disagrees with one
    ///   the wallet holds.
    /// - [`PlatformWalletError::PersisterStore`] when the new addresses could not be stored.
    /// - [`PlatformWalletError::P2pqkhAddressStorageUnsupported`] when the wallet's backend
    ///   does not store `P2pqkh` addresses at all.
    /// - [`PlatformWalletError::AccountNotFound`] when the wallet has no platform payment
    ///   account, and so nothing to check the seed against or to derive an address in.
    /// - [`PlatformWalletError::WalletNotFound`] when the wallet is gone from the manager.
    pub async fn derive_p2pqkh_addresses(
        &self,
        seed: &[u8; 64],
        key_type: KeyType,
    ) -> WalletResult<Vec<P2pqkhAddressRecord>> {
        self.require_p2pqkh_address_storage()?;
        let (network, accounts) = self.platform_payment_accounts().await?;
        self.refuse_a_seed_of_another_wallet(seed, network, &accounts)?;

        let branches = self.p2pqkh_branches(key_type, &accounts);
        // Read the book, derive with no lock held, then write: key generation is the slow
        // part, and a reconciliation that ends meanwhile must not wait for it.
        let book: P2pqkhAddressBook = self.p2pqkh_book().clone();
        let derived = book.derive_missing(seed, network, &branches)?;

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
        let state = self.ledger.read().await?;
        self.store_registered(&state, |persister| persister.store(changeset.into()))
            .map_err(|_| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?
            .map_err(PlatformWalletError::from_store_failure)?;
        drop(state);

        let mut book = self.p2pqkh_book_mut();
        for record in &records {
            book.insert_derived(record.slot, record.hash)?;
        }
        Ok(records)
    }

    pub(crate) fn apply_p2pqkh_entries(&self, entries: &[P2pqkhAddressEntry]) -> usize {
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

    pub(crate) fn require_p2pqkh_address_storage(&self) -> WalletResult<()> {
        if self.persister.persists_p2pqkh_addresses() {
            return Ok(());
        }
        Err(PlatformWalletError::P2pqkhAddressStorageUnsupported)
    }

    /// Refuses a wallet with none of `accounts`, its platform payment accounts: it has
    /// nowhere to hold a `P2pqkh` address in, and nothing to check a seed against.
    fn require_a_platform_payment_account(
        &self,
        accounts: &[(u32, ExtendedPubKey)],
    ) -> WalletResult<()> {
        if accounts.is_empty() {
            return Err(PlatformWalletError::AccountNotFound(format!(
                "wallet {} has no platform payment account to hold P2PQKH addresses in",
                hex::encode(self.wallet_id)
            )));
        }
        Ok(())
    }

    /// Refuses `seed` unless it derives the key of every one of `accounts`, the wallet's platform
    /// payment accounts: the check in front of everything derived from a seed the wallet is handed.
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
    ) -> WalletResult<()> {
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

    /// Whether a transfer from `account_index` with `inputs` needs the wallet's seed
    /// ([`Self::p2pqkh_signer`]): one of the named inputs is a `P2pqkh` address of the wallet, or
    /// the wallet chooses the inputs, the account has such an address, and the network and this
    /// SDK have the address type.
    ///
    /// Ask it before reading the seed. Nothing is sent by the time it answers. It does not say
    /// that such an address is funded. The network's protocol version is asked only when such an
    /// address is in question and nothing shows the version yet.
    ///
    /// # Errors
    /// All of them are refusals before anything was sent:
    /// - [`PlatformWalletError::WalletRemovedBeforeSend`] when the wallet is no longer the one
    ///   registered under its id.
    /// - [`dash_sdk::Error::ProtocolVersionNotActive`] when a named input is a `P2pqkh` address
    ///   and the network does not have the address type yet, or this SDK is pinned below it.
    /// - [`PlatformWalletError::RefusedBeforeDispatch`] when a named input is a `P2pqkh` address
    ///   the wallet does not hold, as it has no key for it, and when the network's version could
    ///   not be asked.
    /// - [`PlatformWalletError::InvalidParameter`] for [`InputSelection::AutoForAmount`], which a
    ///   transfer does not take.
    pub async fn transfer_needs_p2pqkh_seed(
        &self,
        account_index: u32,
        inputs: &InputSelection,
    ) -> Result<bool, PlatformWalletError> {
        if matches!(inputs, InputSelection::AutoForAmount(_)) {
            return Err(amount_selection_is_withdrawal_only());
        }
        self.spend_needs_p2pqkh_seed(account_index, inputs).await
    }

    /// Whether a withdrawal to Core from `account_index` with `inputs` needs the wallet's seed:
    /// what [`Self::transfer_needs_p2pqkh_seed`] says of a transfer. A withdrawal also takes
    /// [`InputSelection::AutoForAmount`], for which the wallet chooses the inputs as well.
    ///
    /// # Errors
    /// Those of [`Self::transfer_needs_p2pqkh_seed`], the refusal of
    /// [`InputSelection::AutoForAmount`] aside.
    pub async fn withdrawal_needs_p2pqkh_seed(
        &self,
        account_index: u32,
        inputs: &InputSelection,
    ) -> Result<bool, PlatformWalletError> {
        self.spend_needs_p2pqkh_seed(account_index, inputs).await
    }

    /// Whether funding an identity from `account_index`, the wallet choosing the inputs, needs
    /// the wallet's seed: what [`Self::transfer_needs_p2pqkh_seed`] says of a transfer with
    /// [`InputSelection::Auto`]. The account has a `P2pqkh` address, and the network and this
    /// SDK have the address type.
    ///
    /// # Errors
    /// Those [`Self::transfer_needs_p2pqkh_seed`] has for [`InputSelection::Auto`], all of them
    /// refusals before anything was sent.
    pub async fn identity_funding_needs_p2pqkh_seed(
        &self,
        account_index: u32,
    ) -> Result<bool, PlatformWalletError> {
        self.spend_needs_p2pqkh_seed(account_index, &InputSelection::Auto)
            .await
    }

    async fn spend_needs_p2pqkh_seed(
        &self,
        account_index: u32,
        inputs: &InputSelection,
    ) -> Result<bool, PlatformWalletError> {
        self.require_registered_before_send().await?;
        let named: Vec<PlatformAddress> = match inputs {
            InputSelection::Explicit(inputs) => inputs.keys().copied().collect(),
            InputSelection::ExplicitWithNonces(inputs) => inputs.keys().copied().collect(),
            InputSelection::Auto | InputSelection::AutoForAmount(_) => Vec::new(),
        };
        let named = named
            .into_iter()
            .filter(PlatformAddress::is_p2pqkh)
            .collect::<Vec<_>>();
        if let Some(foreign) = named
            .iter()
            .find(|address| !self.holds_p2pqkh_address(address))
        {
            return Err(PlatformWalletError::AddressOperation(format!(
                "{foreign} is not a P2PQKH address this wallet holds; nothing was sent"
            ))
            .before_dispatch());
        }
        let chosen_by_the_wallet = matches!(
            inputs,
            InputSelection::Auto | InputSelection::AutoForAmount(_)
        );
        let in_question = if chosen_by_the_wallet {
            self.account_holds_p2pqkh_addresses(account_index)
        } else {
            !named.is_empty()
        };
        if !in_question {
            return Ok(false);
        }
        let mut usable = self
            .p2pqkh_addresses_active()
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        if !usable && !chosen_by_the_wallet {
            self.sdk
                .ensure_protocol_requirement(ProtocolRequirement {
                    protocol_version: p2pqkh_addresses_since(),
                    method: "broadcast_state_transition",
                    feature: Some("spending from a P2PQKH address"),
                })
                .await
                .map_err(|e| PlatformWalletError::from(e).before_dispatch())?;
            // Not refused: the network reached the version since it was asked.
            usable = self
                .p2pqkh_addresses_active()
                .await
                .map_err(PlatformWalletError::before_dispatch)?;
        }
        // The wallet may have been removed while the network was asked.
        self.require_registered_before_send().await?;
        Ok(usable)
    }

    /// The `P2pqkh` addresses of `account_index` with credits at the last proof for each, with
    /// those credits and the key type: the ones a spend planned without asking Platform for
    /// balances chooses among. An address no proof has spoken for yet, or one last proven
    /// empty, is left out. Whether the network has the address type is not asked here
    /// ([`Self::p2pqkh_addresses_active`]).
    ///
    /// It only reads the address book, so a caller that also reads the `P2pkh` balances does
    /// both under one hold of the wallet-manager lock, as [`Self::total_credits`] does: a
    /// transfer between the wallet's own addresses of the two kinds is then counted once.
    #[cfg(feature = "shielded")]
    pub(crate) fn funded_p2pqkh_addresses(
        &self,
        account_index: u32,
    ) -> Vec<(PlatformAddress, Credits, KeyType)> {
        self.p2pqkh_book()
            .records()
            .filter(|record| record.slot.branch.account_index == account_index)
            .filter_map(|record| {
                let balance = record.balance().filter(|balance| *balance > 0)?;
                Some((record.address(), balance, record.slot.branch.key_type))
            })
            .collect()
    }

    /// Whether a shield from `account_index` may spend a `P2pqkh` address: the account has
    /// one with credits ([`Self::funded_p2pqkh_addresses`]) and the network and this SDK have
    /// the address type. The network's protocol version is asked only when the account has
    /// such an address and nothing shows the version yet.
    ///
    /// # Errors
    /// The SDK's error when the network's version had to be asked and the query failed.
    #[cfg(feature = "shielded")]
    pub(crate) async fn shield_spends_p2pqkh_addresses(
        &self,
        account_index: u32,
    ) -> Result<bool, PlatformWalletError> {
        Ok(!self.funded_p2pqkh_addresses(account_index).is_empty()
            && self.p2pqkh_addresses_active().await?)
    }

    /// Whether a shield from `account_index` that counts the wallet's `P2pqkh` addresses needs
    /// the wallet's seed ([`Self::p2pqkh_signer`]): the account has such an address that the
    /// last proof for it shows credits at, and the network and this SDK have the address type.
    /// A shield chooses its inputs from the balances the wallet holds, so an address without
    /// credits there is never spent and asks for no seed.
    ///
    /// Ask it before reading the seed. Nothing is sent by the time it answers.
    ///
    /// # Errors
    /// Both are refusals before anything was sent:
    /// - [`PlatformWalletError::WalletRemovedBeforeSend`] when the wallet is no longer the one
    ///   registered under its id.
    /// - [`PlatformWalletError::RefusedBeforeDispatch`] when the network's version could not
    ///   be asked.
    #[cfg(feature = "shielded")]
    pub async fn shield_needs_p2pqkh_seed(
        &self,
        account_index: u32,
    ) -> Result<bool, PlatformWalletError> {
        self.require_registered_before_send().await?;
        let needed = self
            .shield_spends_p2pqkh_addresses(account_index)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        // The wallet may have been removed while the network was asked.
        self.require_registered_before_send().await?;
        Ok(needed)
    }

    fn account_holds_p2pqkh_addresses(&self, account_index: u32) -> bool {
        self.p2pqkh_book()
            .records()
            .any(|record| record.slot.branch.account_index == account_index)
    }

    async fn require_registered_before_send(&self) -> Result<(), PlatformWalletError> {
        if self.ledger.is_current().await {
            return Ok(());
        }
        Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
            self.wallet_id,
        )))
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
    /// Building a signer sends nothing, and every error says so (`NotSent`):
    /// - [`PlatformWalletError::SeedMismatch`] when `seed` is not the seed of this wallet.
    /// - [`PlatformWalletError::AccountNotFound`] when the wallet has no platform payment
    ///   account: there is nothing to check the seed against, so no seed is taken.
    /// - [`PlatformWalletError::WalletRemovedBeforeSend`] when the wallet is no longer the one
    ///   registered under its id.
    pub async fn p2pqkh_signer(&self, seed: &[u8; 64]) -> WalletResult<P2pqkhSeedSigner> {
        self.require_registered_before_send().await?;
        let (network, accounts) = self
            .platform_payment_accounts()
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        self.refuse_a_seed_of_another_wallet(seed, network, &accounts)
            .map_err(PlatformWalletError::before_dispatch)?;
        Ok(P2pqkhSeedSigner::new(seed, network, &self.p2pqkh_book()))
    }

    /// [`Self::transfer`], signing for the wallet's `P2pqkh` addresses with keys derived from
    /// its BIP39 `seed` and for every other address with `other`. `seed` is `None` when
    /// [`Self::transfer_needs_p2pqkh_seed`] says the transfer needs none.
    ///
    /// Nothing is sent once the wallet is removed, or registered again under its id, also when
    /// that happens while the transfer is prepared or signed. A removal that comes after the last
    /// signature waits until the transfer is sent and its new balances are recorded; it never
    /// waits for `other` to sign.
    ///
    /// # Errors
    /// Those of [`Self::transfer`] and [`Self::p2pqkh_signer`], and
    /// [`PlatformWalletError::WalletRemovedBeforeSend`] when the wallet was removed before the
    /// transfer was sent.
    pub async fn transfer_with_p2pqkh_seed<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        inputs: InputSelection,
        outputs: BTreeMap<PlatformAddress, Credits>,
        fee_strategy: AddressFundsFeeStrategy,
        seed: Option<Zeroizing<[u8; 64]>>,
        other: &S,
    ) -> Result<Written<PlatformAddressChangeSet>, PlatformWalletError> {
        self.transfer_with_p2pqkh_seed_within_fee_limit(
            account_index,
            inputs,
            outputs,
            fee_strategy,
            None,
            seed,
            other,
        )
        .await
    }

    /// [`Self::transfer_with_p2pqkh_seed`], held to `max_fee_credits` as
    /// [`Self::transfer_within_fee_limit`] holds a transfer to it.
    /// [`Self::preflight_transfer_with_held_p2pqkh`] gives the figure the limit is compared with.
    #[allow(clippy::too_many_arguments)]
    pub async fn transfer_with_p2pqkh_seed_within_fee_limit<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        inputs: InputSelection,
        outputs: BTreeMap<PlatformAddress, Credits>,
        fee_strategy: AddressFundsFeeStrategy,
        max_fee_credits: Option<Credits>,
        seed: Option<Zeroizing<[u8; 64]>>,
        other: &S,
    ) -> Result<Written<PlatformAddressChangeSet>, PlatformWalletError> {
        let Some(seed) = seed else {
            return self
                .transfer_while_registered(
                    account_index,
                    inputs,
                    outputs,
                    fee_strategy,
                    max_fee_credits,
                    other,
                )
                .await;
        };
        let p2pqkh = self.p2pqkh_signer(&seed).await?;
        // The signer holds its own copy, wiped when it is dropped.
        drop(seed);
        let signer = WithP2pqkhSigner {
            p2pqkh: &p2pqkh,
            other,
        };
        self.transfer_while_registered(
            account_index,
            inputs,
            outputs,
            fee_strategy,
            max_fee_credits,
            &signer,
        )
        .await
    }

    /// What [`Self::transfer_with_p2pqkh_seed`] would spend and keep for its fee with `other`
    /// when the wallet chooses the inputs, and the most it could send:
    /// [`Self::preflight_transfer`] with the account's `P2pqkh` addresses among the candidates.
    /// It needs no seed, since the wallet knows which `P2pqkh` addresses its seed signs for.
    /// Nothing is signed or sent.
    ///
    /// # Errors
    /// Those of [`Self::preflight_transfer`].
    pub async fn preflight_transfer_with_held_p2pqkh<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        outputs: &BTreeMap<PlatformAddress, Credits>,
        fee_strategy: &[AddressFundsFeeStrategyStep],
        other: &S,
    ) -> Result<TransferPreflight, PlatformWalletError> {
        // As the transfer: where it needs no seed, `other` signs alone and decides alone which
        // addresses are chosen among.
        if !self.account_holds_p2pqkh_addresses(account_index)
            || !self.p2pqkh_addresses_active().await?
        {
            return self
                .preflight_transfer(account_index, outputs, fee_strategy, other)
                .await;
        }
        let signer = HeldP2pqkhAddresses {
            held: self
                .p2pqkh_book()
                .records()
                .filter(|record| record.slot.branch.account_index == account_index)
                .map(|record| record.address())
                .collect(),
            other,
        };
        self.preflight_transfer(account_index, outputs, fee_strategy, &signer)
            .await
    }

    async fn transfer_while_registered<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        inputs: InputSelection,
        outputs: BTreeMap<PlatformAddress, Credits>,
        fee_strategy: AddressFundsFeeStrategy,
        max_fee_credits: Option<Credits>,
        signer: &S,
    ) -> Result<Written<PlatformAddressChangeSet>, PlatformWalletError> {
        // Outlives the transfer, so its guard covers the recording of the new balances.
        let signer = RegisteredSigner::new(signer, self);
        let sent = self
            .transfer_within_fee_limit(
                account_index,
                inputs,
                outputs,
                fee_strategy,
                max_fee_credits,
                None,
                &signer,
            )
            .await;
        self.sent_unless_removed(&signer, sent)
    }

    fn sent_unless_removed<S>(
        &self,
        signer: &RegisteredSigner<'_, S>,
        sent: Result<Written<PlatformAddressChangeSet>, PlatformWalletError>,
    ) -> Result<Written<PlatformAddressChangeSet>, PlatformWalletError> {
        if signer.removed() {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id,
            )));
        }
        sent
    }

    /// [`Self::withdraw`], signing for the wallet's `P2pqkh` addresses with keys derived from
    /// its BIP39 `seed` and for every other address with `other`. `seed` is `None` when
    /// [`Self::withdrawal_needs_p2pqkh_seed`] says the withdrawal needs none.
    ///
    /// A wallet removed meanwhile sends nothing, as in [`Self::transfer_with_p2pqkh_seed`].
    /// [`Self::preflight_withdrawal_with_held_p2pqkh`] gives the plan this makes when the wallet
    /// chooses the inputs.
    ///
    /// # Errors
    /// Those of [`Self::withdraw`] and [`Self::p2pqkh_signer`], and
    /// [`PlatformWalletError::WalletRemovedBeforeSend`] when the wallet was removed before the
    /// withdrawal was sent.
    #[allow(clippy::too_many_arguments)]
    pub async fn withdraw_with_p2pqkh_seed<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        inputs: InputSelection,
        output_script: CoreScript,
        core_fee_per_byte: u32,
        fee_strategy: AddressFundsFeeStrategy,
        seed: Option<Zeroizing<[u8; 64]>>,
        other: &S,
    ) -> Result<Written<PlatformAddressChangeSet>, PlatformWalletError> {
        self.withdraw_with_p2pqkh_seed_within_fee_limit(
            account_index,
            inputs,
            output_script,
            core_fee_per_byte,
            fee_strategy,
            None,
            seed,
            other,
        )
        .await
    }

    /// [`Self::withdraw_with_p2pqkh_seed`], held to `max_fee_credits` as
    /// [`Self::withdraw_within_fee_limit`] holds a withdrawal to it.
    #[allow(clippy::too_many_arguments)]
    pub async fn withdraw_with_p2pqkh_seed_within_fee_limit<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        inputs: InputSelection,
        output_script: CoreScript,
        core_fee_per_byte: u32,
        fee_strategy: AddressFundsFeeStrategy,
        max_fee_credits: Option<Credits>,
        seed: Option<Zeroizing<[u8; 64]>>,
        other: &S,
    ) -> Result<Written<PlatformAddressChangeSet>, PlatformWalletError> {
        let Some(seed) = seed else {
            return self
                .withdraw_while_registered(
                    account_index,
                    inputs,
                    output_script,
                    core_fee_per_byte,
                    fee_strategy,
                    max_fee_credits,
                    other,
                )
                .await;
        };
        let p2pqkh = self.p2pqkh_signer(&seed).await?;
        // The signer holds its own copy, wiped when it is dropped.
        drop(seed);
        let signer = WithP2pqkhSigner {
            p2pqkh: &p2pqkh,
            other,
        };
        self.withdraw_while_registered(
            account_index,
            inputs,
            output_script,
            core_fee_per_byte,
            fee_strategy,
            max_fee_credits,
            &signer,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn withdraw_while_registered<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        inputs: InputSelection,
        output_script: CoreScript,
        core_fee_per_byte: u32,
        fee_strategy: AddressFundsFeeStrategy,
        max_fee_credits: Option<Credits>,
        signer: &S,
    ) -> Result<Written<PlatformAddressChangeSet>, PlatformWalletError> {
        // Outlives the withdrawal, so its guard covers the recording of the new balances.
        let signer = RegisteredSigner::new(signer, self);
        let sent = self
            .withdraw_within_fee_limit(
                account_index,
                inputs,
                output_script,
                core_fee_per_byte,
                fee_strategy,
                max_fee_credits,
                None,
                &signer,
            )
            .await;
        self.sent_unless_removed(&signer, sent)
    }

    /// The plan [`Self::withdraw_with_p2pqkh_seed`] makes with `other` when the wallet chooses
    /// the inputs: of everything, or of exactly `amount` credits. It needs no seed, since the
    /// wallet knows which `P2pqkh` addresses its seed signs for. Nothing is signed or sent.
    ///
    /// # Errors
    /// Those of [`Self::preflight_withdrawal_with_signer`] and
    /// [`Self::preflight_withdrawal_amount_with_signer`].
    pub async fn preflight_withdrawal_with_held_p2pqkh<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        amount: Option<Credits>,
        core_fee_per_byte: u32,
        other: &S,
    ) -> Result<WithdrawalPlan, PlatformWalletError> {
        // As the withdrawal: where it needs no seed, `other` signs alone and decides alone
        // which addresses are chosen among.
        if !self.account_holds_p2pqkh_addresses(account_index)
            || !self.p2pqkh_addresses_active().await?
        {
            return self
                .plan_withdrawal(account_index, amount, core_fee_per_byte, other, None)
                .await
                .and_then(|plan| self.not_held_by_a_pending_operation(plan));
        }
        let signer = HeldP2pqkhAddresses {
            held: self
                .p2pqkh_book()
                .records()
                .filter(|record| record.slot.branch.account_index == account_index)
                .map(|record| record.address())
                .collect(),
            other,
        };
        self.plan_withdrawal(account_index, amount, core_fee_per_byte, &signer, None)
            .await
            .and_then(|plan| self.not_held_by_a_pending_operation(plan))
    }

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

    pub(super) async fn platform_payment_accounts(
        &self,
    ) -> WalletResult<(Network, Vec<(u32, ExtendedPubKey)>)> {
        let state = self.ledger.read().await.map_err(|_| {
            PlatformWalletError::WalletNotFound(format!(
                "Wallet {} not found in wallet manager",
                hex::encode(self.wallet_id)
            ))
        })?;
        let wallet = state.wallet();
        let accounts = wallet
            .accounts
            .platform_payment_accounts
            .iter()
            .filter(|(key, _)| key.key_class.get() == P2PQKH_KEY_CLASS)
            .map(|(key, account)| (key.account.get(), account.account_xpub))
            .collect();
        Ok((wallet.network, accounts))
    }

    fn p2pqkh_branches(
        &self,
        key_type: KeyType,
        accounts: &[(u32, ExtendedPubKey)],
    ) -> Vec<P2pqkhAddressBranch> {
        Self::p2pqkh_branches_of(&self.p2pqkh_book(), key_type, accounts)
    }

    /// The branches of `accounts` the wallet holds addresses in or should: the one of
    /// `key_type` in each account, and every branch `book` holds an address of. For a caller
    /// that reads more of `book` under the same hold.
    pub(super) fn p2pqkh_branches_of(
        book: &P2pqkhAddressBook,
        key_type: KeyType,
        accounts: &[(u32, ExtendedPubKey)],
    ) -> Vec<P2pqkhAddressBranch> {
        let mut branches: BTreeSet<P2pqkhAddressBranch> = accounts
            .iter()
            .map(|(account_index, _)| P2pqkhAddressBranch::new(*account_index, key_type))
            .collect();
        branches.extend(book.branches().filter(|branch| {
            accounts
                .iter()
                .any(|(account_index, _)| *account_index == branch.account_index)
        }));
        branches.into_iter().collect()
    }
}
