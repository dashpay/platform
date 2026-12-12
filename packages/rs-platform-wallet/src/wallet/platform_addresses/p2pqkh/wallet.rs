//! `P2pqkh` address operations on [`PlatformAddressWallet`].

use std::collections::BTreeSet;

use dash_sdk::platform::FetchMany;
use dash_sdk::query_types::AddressInfo;
use dpp::address_funds::PlatformAddress;
use dpp::identity::KeyType;
use key_wallet::bip32::ExtendedPubKey;
use key_wallet::Network;

use super::book::{P2pqkhAddressBook, P2pqkhAddressEntry, P2pqkhAddressRecord, P2pqkhBalance};
use super::derivation::{
    seed_derives_platform_payment_account, P2pqkhAddressBranch, P2PQKH_KEY_CLASS,
};
use super::signer::P2pqkhSeedSigner;
use crate::changeset::{Merge, PersistenceCapabilities, PlatformAddressChangeSet};
use crate::error::PlatformWalletError;
use crate::wallet::platform_addresses::{address_lookup_batches, PlatformAddressWallet};

impl PlatformAddressWallet {
    /// All `P2pqkh` addresses held by the wallet with their last proven states.
    pub fn p2pqkh_addresses(&self) -> Vec<P2pqkhAddressRecord> {
        self.p2pqkh_book().records().collect()
    }

    /// Sum of proven `P2pqkh` balances and count of unproven addresses.
    pub fn p2pqkh_balance(&self) -> P2pqkhBalance {
        self.p2pqkh_book().balance()
    }

    /// Whether `address` is a `P2pqkh` address held by this wallet.
    pub fn holds_p2pqkh_address(&self, address: &PlatformAddress) -> bool {
        self.p2pqkh_book().contains(address)
    }

    /// `P2pqkh` addresses whose proven state or used marker missed storage and will ride the next
    /// proven-state write (or [`Self::refresh_p2pqkh_addresses`]).
    pub fn p2pqkh_addresses_awaiting_storage(&self) -> Vec<PlatformAddress> {
        self.p2pqkh_unstored()
            .iter()
            .map(|hash| PlatformAddress::P2pqkh(*hash))
            .collect()
    }

    /// Explicitly query Platform (with proofs) for the named wallet-owned `P2pqkh` addresses,
    /// record the answers in the book, and persist every queried row.
    ///
    /// Never called automatically by the wallet (named queries link addresses to the queried node).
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

    /// Next unused `P2pqkh` receive address of `key_type` in `account_index` (no seed required).
    pub fn p2pqkh_receive_address(
        &self,
        account_index: u32,
        key_type: KeyType,
    ) -> Result<PlatformAddress, PlatformWalletError> {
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

    /// Number of missing `P2pqkh` addresses up to the gap limit across all accounts.
    pub async fn p2pqkh_addresses_to_derive(
        &self,
        key_type: KeyType,
    ) -> Result<usize, PlatformWalletError> {
        self.require_p2pqkh_address_storage()?;
        let (_, accounts) = self.platform_payment_accounts().await?;
        let branches = self.p2pqkh_branches(key_type, &accounts);
        let book = self.p2pqkh_book();
        Ok(branches
            .iter()
            .map(|branch| book.missing_indexes(*branch).len())
            .sum())
    }

    /// Derive missing `P2pqkh` addresses from BIP-39 `seed`, persist them durably first, and add
    /// them to the in-memory address book.
    pub async fn derive_p2pqkh_addresses(
        &self,
        seed: &[u8; 64],
        key_type: KeyType,
    ) -> Result<Vec<P2pqkhAddressRecord>, PlatformWalletError> {
        self.require_p2pqkh_address_storage()?;
        let (network, accounts) = self.platform_payment_accounts().await?;
        self.refuse_a_seed_of_another_wallet(seed, network, &accounts)?;

        let branches = self.p2pqkh_branches(key_type, &accounts);
        let book = self.p2pqkh_book().clone();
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
        let wm = self.wallet_manager.read().await;
        self.store_registered(&wm, |persister| persister.store_durably(changeset.into()))
            .map_err(|_| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?
            .map_err(|not_durable| self.persister.classify_not_durable(not_durable))?;
        drop(wm);

        let mut book = self.p2pqkh_book_mut();
        for record in &records {
            book.insert_derived(record.slot, record.hash)?;
        }
        Ok(records)
    }

    /// Apply replayed `P2pqkh` entries to the book, skipping mismatched or unsupported entries.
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

    fn require_p2pqkh_address_storage(&self) -> Result<(), PlatformWalletError> {
        if self.persister.persists_p2pqkh_addresses() {
            return Ok(());
        }
        Err(PlatformWalletError::Persistence(format!(
            "holding P2PQKH addresses requires persistence capabilities {:?}",
            PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES.names()
        )))
    }

    fn refuse_a_seed_of_another_wallet(
        &self,
        seed: &[u8; 64],
        network: Network,
        accounts: &[(u32, ExtendedPubKey)],
    ) -> Result<(), PlatformWalletError> {
        if accounts.is_empty() {
            return Err(PlatformWalletError::AccountNotFound(format!(
                "wallet {} has no platform payment account to hold P2PQKH addresses in",
                hex::encode(self.wallet_id)
            )));
        }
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

    /// Build a [`P2pqkhSeedSigner`] for the `P2pqkh` addresses currently held, verifying `seed`
    /// belongs to this wallet first.
    pub async fn p2pqkh_signer(
        &self,
        seed: &[u8; 64],
    ) -> Result<P2pqkhSeedSigner, PlatformWalletError> {
        let (network, accounts) = self.platform_payment_accounts().await?;
        self.refuse_a_seed_of_another_wallet(seed, network, &accounts)?;
        Ok(P2pqkhSeedSigner::new(seed, network, &self.p2pqkh_book()))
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
