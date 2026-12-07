//! The `P2pqkh` addresses of a [`PlatformAddressWallet`]: reading them, and deriving more of
//! them from the wallet's seed.

use std::collections::BTreeSet;

use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::KeyType;
use key_wallet::bip32::ExtendedPubKey;
use key_wallet::Network;

use super::book::{P2pqkhAddressBook, P2pqkhAddressEntry, P2pqkhAddressRecord};
use super::derivation::{
    seed_derives_platform_payment_account, P2pqkhAddressBranch, P2PQKH_KEY_CLASS,
};
use super::signer::P2pqkhSeedSigner;
use crate::changeset::PlatformAddressChangeSet;
use crate::error::PlatformWalletError;
use crate::wallet::platform_addresses::PlatformAddressWallet;

impl PlatformAddressWallet {
    /// Every `P2pqkh` address the wallet holds, by account, key type and index, with what
    /// Platform is proven to hold for each as of the last sync or transition.
    pub fn p2pqkh_addresses(&self) -> Vec<P2pqkhAddressRecord> {
        self.p2pqkh_book().records().collect()
    }

    /// The credits Platform is proven to hold across the wallet's `P2pqkh` addresses.
    pub fn p2pqkh_total_credits(&self) -> Credits {
        self.p2pqkh_book().total_credits()
    }

    /// Whether `address` is a `P2pqkh` address the wallet holds.
    pub fn holds_p2pqkh_address(&self, address: &PlatformAddress) -> bool {
        self.p2pqkh_book().contains(address)
    }

    /// The `P2pqkh` address of `key_type` to receive at next in `account_index`: the lowest
    /// derived one that is not known to have held credits.
    ///
    /// Nothing is derived here, so the wallet does not need its seed.
    ///
    /// # Errors
    /// [`PlatformWalletError::AddressNotFound`] when the wallet holds no unused address of the
    /// key type in the account: none is derived yet, or every derived one is used. Hand the
    /// wallet its seed ([`Self::derive_p2pqkh_addresses`]) and ask again.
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

    /// How many `P2pqkh` addresses of `key_type` the wallet should hold and does not: the
    /// addresses [`Self::derive_p2pqkh_addresses`] would derive. Above zero, the wallet needs
    /// its seed to offer a receive address or to find what its further addresses hold.
    ///
    /// # Errors
    /// [`PlatformWalletError::WalletNotFound`] when the wallet is gone from the manager.
    pub async fn p2pqkh_addresses_to_derive(
        &self,
        key_type: KeyType,
    ) -> Result<usize, PlatformWalletError> {
        let (_, accounts) = self.platform_payment_accounts().await?;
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
    /// state yet, so the next [`sync_balances`](Self::sync_balances) scans the address tree
    /// for it.
    ///
    /// Derivation runs outside the wallet's locks. A failure to store the new addresses is
    /// logged and not returned: they stay held in memory, and the same seed derives them
    /// again.
    ///
    /// # Errors
    /// - [`PlatformWalletError::SeedMismatch`] when `seed` is not the seed of this wallet:
    ///   it does not derive the key of one of the wallet's platform payment accounts. Nothing
    ///   is derived from it.
    /// - [`PlatformWalletError::KeyDerivation`] when `key_type` is not one a `P2pqkh` address
    ///   may use.
    /// - [`PlatformWalletError::AddressOperation`] when a derived address disagrees with one
    ///   the wallet holds.
    /// - [`PlatformWalletError::WalletNotFound`] when the wallet is gone from the manager.
    pub async fn derive_p2pqkh_addresses(
        &self,
        seed: &[u8; 64],
        key_type: KeyType,
    ) -> Result<Vec<P2pqkhAddressRecord>, PlatformWalletError> {
        let (network, accounts) = self.platform_payment_accounts().await?;
        self.refuse_a_seed_of_another_wallet(seed, network, &accounts)?;

        let branches = self.p2pqkh_branches(key_type, &accounts);
        // Read the book, derive with no lock held, then write: key generation is the slow
        // part, and a sync pass that ends meanwhile must not wait for it.
        let book: P2pqkhAddressBook = self.p2pqkh_book().clone();
        let derived = book.derive_missing(seed, network, &branches)?;

        let mut records = Vec::new();
        {
            let mut book = self.p2pqkh_book_mut();
            for (slot, hash) in derived {
                if book.insert_derived(slot, hash)? {
                    records.push(P2pqkhAddressRecord {
                        slot,
                        hash,
                        funds: None,
                    });
                }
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
                })
                .collect(),
            ..Default::default()
        };
        if let Err(e) = self.persister.store(changeset.into()) {
            tracing::error!(
                wallet_id = %hex::encode(self.wallet_id),
                error = %e,
                "failed to store newly derived P2PQKH addresses; they are held in memory and \
                 derive again from the seed"
            );
        }
        Ok(records)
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
    /// # Errors
    /// - [`PlatformWalletError::SeedMismatch`] when `seed` is not the seed of this wallet.
    /// - [`PlatformWalletError::WalletNotFound`] when the wallet is gone from the manager.
    pub async fn p2pqkh_signer(
        &self,
        seed: &[u8; 64],
    ) -> Result<P2pqkhSeedSigner, PlatformWalletError> {
        let (network, accounts) = self.platform_payment_accounts().await?;
        self.refuse_a_seed_of_another_wallet(seed, network, &accounts)?;
        Ok(P2pqkhSeedSigner::new(seed, network, &self.p2pqkh_book()))
    }

    /// Refuses `seed` unless it derives the key of every one of `accounts`, the wallet's
    /// platform payment accounts: the check in front of everything derived from a seed the
    /// wallet is handed. A wallet with no such account has nothing to check a seed against,
    /// and holds no `P2pqkh` address to derive or sign for either.
    fn refuse_a_seed_of_another_wallet(
        &self,
        seed: &[u8; 64],
        network: Network,
        accounts: &[(u32, ExtendedPubKey)],
    ) -> Result<(), PlatformWalletError> {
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
