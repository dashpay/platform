//! Answers about a recovery phrase that are needed before any wallet exists,
//! such as when importing, migrating or repairing a phrase.
//!
//! Every phrase is read in any supported BIP-39 language. Each answer takes
//! the wallet's optional BIP-39 passphrase (the "25th word"); `""` means the
//! wallet has none. The passphrase is part of the seed, so the same phrase
//! with another passphrase is another wallet, with another id and other
//! addresses.

use crate::WalletResult;
use std::fmt::Display;

use dashcore::{Address, Network};
use key_wallet::account::derivation::AccountDerivation;
use key_wallet::account::StandardAccountType;
use key_wallet::bip32::{ChildIndex, ExtendedPrivKey, ExtendedPubKey};
use key_wallet::managed_account::address_pool::AddressPoolType;
use key_wallet::wallet::root_extended_keys::{RootExtendedPrivKey, RootExtendedPubKey};
use key_wallet::{Account, AccountType, Mnemonic, Wallet};
use zeroize::{Zeroize, Zeroizing};

use super::platform_wallet::WalletId;
use crate::error::PlatformWalletError;

/// Returns the id the manager gives the wallet of `mnemonic` and `passphrase`
/// on `network`, without creating a wallet. One phrase and passphrase have a
/// distinct id per network.
pub fn wallet_id_for_mnemonic(
    mnemonic: &str,
    passphrase: &str,
    network: Network,
) -> WalletResult<WalletId> {
    let seed = seed_for_mnemonic(mnemonic, passphrase)?;
    wallet_id_for_seed(&seed, network)
}

/// Returns the seed of `mnemonic` and `passphrase` only when it is the seed of
/// the wallet `wallet_id` on `network`.
///
/// For a seed a host resolver handed over for a wallet id the caller named,
/// where no wallet is at hand to compare an account key with: a resolver
/// mapped to the wrong wallet, or one that returns a stale passphrase, gives
/// another wallet's seed, whose keys would be stored as this wallet's.
/// Refused as [`PlatformWalletError::InvalidParameter`].
///
/// The id is the one the seed has on `network` or the one it had before ids
/// were scoped to a network ([`root_key_is_of_wallet`]).
pub fn seed_of_wallet_for_mnemonic(
    mnemonic: &str,
    passphrase: &str,
    network: Network,
    wallet_id: &WalletId,
) -> WalletResult<Zeroizing<[u8; 64]>> {
    let seed = seed_for_mnemonic(mnemonic, passphrase)?;
    let root = RootExtendedPrivKey::new_master(&*seed).map_err(key_derivation)?;
    if !root_key_is_of_wallet(&root.to_root_extended_pub_key(), network, wallet_id) {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "the mnemonic and passphrase are not those of wallet {} on {network}",
            hex::encode(wallet_id)
        )));
    }
    Ok(seed)
}

/// Whether `wallet_id` is the id of the wallet whose root public key is
/// `root`, on `network`.
///
/// A wallet keeps the id it was created with. Ids are scoped to the network
/// now; a wallet created before that, and restored since, still has the id of
/// its root key alone, so both are its id. The scoped id of another network is
/// not.
pub(crate) fn root_key_is_of_wallet(
    root: &RootExtendedPubKey,
    network: Network,
    wallet_id: &WalletId,
) -> bool {
    *wallet_id == Wallet::compute_wallet_id_from_root_extended_pub_key(root, Some(network))
        || *wallet_id == Wallet::compute_wallet_id_from_root_extended_pub_key(root, None)
}

/// The id the manager gives the wallet of `seed` on `network`.
fn wallet_id_for_seed(seed: &[u8; 64], network: Network) -> WalletResult<WalletId> {
    let root = RootExtendedPrivKey::new_master(seed).map_err(key_derivation)?;
    Ok(Wallet::compute_wallet_id_from_root_extended_pub_key(
        &root.to_root_extended_pub_key(),
        Some(network),
    ))
}

/// Returns the first receive address of `mnemonic` and `passphrase` on
/// `network`: index 0 of the external chain of BIP-44 account 0.
pub fn first_receive_address_for_mnemonic(
    mnemonic: &str,
    passphrase: &str,
    network: Network,
) -> WalletResult<Address> {
    let account_type = AccountType::Standard {
        index: ChildIndex::ZERO,
        standard_account_type: StandardAccountType::BIP44Account,
    };
    let path = account_type.derivation_path(network);
    let mut master = master_key_for_mnemonic(mnemonic, passphrase, network)?;
    let account_xpriv = master.derive_priv(&path);
    master.private_key.zeroize();
    let mut account_xpriv = account_xpriv.map_err(key_derivation)?;
    let account_xpub = ExtendedPubKey::from_priv(&account_xpriv);
    account_xpriv.private_key.zeroize();
    Account::from_xpub(None, account_type, account_xpub, network)
        .and_then(|account| account.derive_address_at(AddressPoolType::External, 0, None))
        .map_err(key_derivation)
}

pub(super) fn key_derivation(e: impl Display) -> PlatformWalletError {
    PlatformWalletError::KeyDerivation(e.to_string())
}

/// Parses a BIP-39 mnemonic in any supported language.
///
/// Since rust-dashcore#981 `Mnemonic::from_phrase` is the auto-detecting
/// parse, with English diagnostics kept when nothing matches. This reduces its
/// error to the one message every caller reports.
pub fn parse_mnemonic_any_language(phrase: &str) -> Result<Mnemonic, &'static str> {
    Mnemonic::from_phrase(phrase).map_err(|_| "phrase does not match any supported BIP-39 wordlist")
}

/// Returns the 64-byte BIP-39 seed of `mnemonic` and `passphrase`, wiped when
/// dropped.
///
/// `passphrase` is taken as the user typed it: BIP-39 normalizes it (NFKD)
/// while deriving. `""` is the seed of a wallet without a passphrase.
pub fn seed_for_mnemonic(mnemonic: &str, passphrase: &str) -> WalletResult<Zeroizing<[u8; 64]>> {
    let mnemonic = parse_mnemonic_any_language(mnemonic)
        .map_err(|e| PlatformWalletError::InvalidParameter(e.to_string()))?;
    Ok(mnemonic.to_seed(passphrase))
}

/// Returns the BIP-32 master key of `mnemonic` and `passphrase` on `network`,
/// wiped when dropped.
pub fn master_key_for_mnemonic(
    mnemonic: &str,
    passphrase: &str,
    network: Network,
) -> WalletResult<ExtendedPrivKey> {
    let seed = seed_for_mnemonic(mnemonic, passphrase)?;
    ExtendedPrivKey::new_master(network, &*seed).map_err(key_derivation)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{
        TEST_FRENCH_MNEMONIC as FRENCH, TEST_INVALID_MNEMONIC as GIBBERISH,
        TEST_PLATFORM_WALLET_MNEMONIC as ENGLISH,
    };
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Seed;

    /// The all-zero-entropy phrase of the BIP-39 reference vectors.
    const BIP39_VECTOR_PHRASE: &str = "abandon abandon abandon abandon abandon abandon abandon \
                                       abandon abandon abandon abandon about";
    /// Its seed without a passphrase.
    const BIP39_VECTOR_SEED: &str = "5eb00bbddcf069084889a8ab9155568165f5c453ccb85e70811aaed6f6da5fc1\
                                     9a5ac40b389cd370d086206dec8aa6c43daea6690f20ad3d8d48b2d2ce9e38e4";
    /// Its seed with the reference vectors' passphrase, `TREZOR`.
    const BIP39_VECTOR_SEED_TREZOR: &str =
        "c55257c360c07c72029aebc1b53c05ed0362ada38ead3e3e9efa3708e53495531\
         f09a6987599d18264c1e1c92f2cf141630c7a3c4ab7c81b2f001698e7463b04";

    #[test]
    fn should_derive_the_bip39_reference_seeds() {
        assert_eq!(
            hex::encode(&seed_for_mnemonic(BIP39_VECTOR_PHRASE, "").unwrap()[..]),
            BIP39_VECTOR_SEED
        );
        assert_eq!(
            hex::encode(&seed_for_mnemonic(BIP39_VECTOR_PHRASE, "TREZOR").unwrap()[..]),
            BIP39_VECTOR_SEED_TREZOR
        );
    }

    #[test]
    fn should_match_the_id_of_a_created_wallet() {
        for phrase in [ENGLISH, FRENCH] {
            assert_eq!(
                seed_for_mnemonic(phrase, "").unwrap()[..],
                Mnemonic::from_phrase(phrase).unwrap().to_seed("")[..]
            );
            for network in [Network::Mainnet, Network::Testnet, Network::Devnet] {
                let wallet = Wallet::from_mnemonic(
                    Mnemonic::from_phrase(phrase).unwrap(),
                    network,
                    WalletAccountCreationOptions::Default,
                )
                .unwrap();
                assert_eq!(
                    wallet_id_for_mnemonic(phrase, "", network).unwrap(),
                    wallet.wallet_id,
                    "{network:?}"
                );
            }
        }
        assert_ne!(
            wallet_id_for_mnemonic(ENGLISH, "", Network::Mainnet).unwrap(),
            wallet_id_for_mnemonic(ENGLISH, "", Network::Testnet).unwrap()
        );
        std::assert_matches!(
            wallet_id_for_mnemonic(GIBBERISH, "", Network::Mainnet),
            Err(PlatformWalletError::InvalidParameter(_))
        );
    }

    #[test]
    fn should_give_a_passphrase_wallet_the_id_of_its_seed() {
        for phrase in [ENGLISH, FRENCH] {
            for network in [Network::Mainnet, Network::Testnet, Network::Devnet] {
                let seed = Mnemonic::from_phrase(phrase).unwrap().to_seed("TREZOR");
                let wallet = Wallet::from_seed(
                    Seed::new(*seed),
                    network,
                    WalletAccountCreationOptions::Default,
                )
                .unwrap();
                let with_passphrase = wallet_id_for_mnemonic(phrase, "TREZOR", network).unwrap();
                assert_eq!(with_passphrase, wallet.wallet_id, "{network:?}");
                assert_ne!(
                    with_passphrase,
                    wallet_id_for_mnemonic(phrase, "", network).unwrap(),
                    "{network:?}"
                );
                assert_ne!(
                    with_passphrase,
                    wallet_id_for_mnemonic(phrase, "trezor", network).unwrap(),
                    "{network:?}"
                );
            }
        }
    }

    #[test]
    fn should_give_the_seed_only_to_the_wallet_it_belongs_to() {
        let id = wallet_id_for_mnemonic(ENGLISH, "TREZOR", Network::Testnet).unwrap();
        assert_eq!(
            seed_of_wallet_for_mnemonic(ENGLISH, "TREZOR", Network::Testnet, &id).unwrap()[..],
            seed_for_mnemonic(ENGLISH, "TREZOR").unwrap()[..]
        );
        // Another passphrase, another phrase and another network are each
        // another wallet.
        for (phrase, passphrase, network) in [
            (ENGLISH, "", Network::Testnet),
            (FRENCH, "TREZOR", Network::Testnet),
            (ENGLISH, "TREZOR", Network::Mainnet),
        ] {
            std::assert_matches!(
                seed_of_wallet_for_mnemonic(phrase, passphrase, network, &id),
                Err(PlatformWalletError::InvalidParameter(_))
            );
        }
    }

    /// A wallet created before ids were scoped to a network keeps the id of
    /// its root key alone, on every network.
    #[test]
    fn should_give_the_seed_to_a_wallet_with_the_id_it_had_before_network_scoping() {
        let seed = seed_for_mnemonic(ENGLISH, "TREZOR").unwrap();
        let root = RootExtendedPrivKey::new_master(&*seed).unwrap();
        let legacy = Wallet::compute_wallet_id_from_root_extended_pub_key(
            &root.to_root_extended_pub_key(),
            None,
        );
        for network in [Network::Mainnet, Network::Testnet] {
            assert_eq!(
                seed_of_wallet_for_mnemonic(ENGLISH, "TREZOR", network, &legacy).unwrap()[..],
                seed[..]
            );
        }
        std::assert_matches!(
            seed_of_wallet_for_mnemonic(ENGLISH, "", Network::Testnet, &legacy),
            Err(PlatformWalletError::InvalidParameter(_))
        );
    }

    #[test]
    fn should_derive_the_pinned_first_receive_addresses() {
        for (phrase, network, expected) in [
            (
                ENGLISH,
                Network::Mainnet,
                "XoJA8qE3N2Y3jMLEtZ3vcN42qseZ8LvFf5",
            ),
            (
                FRENCH,
                Network::Mainnet,
                "XvdJKc1Qf9QWHfHTp8rpiNZ3ZWLGcFnoqV",
            ),
            (
                FRENCH,
                Network::Testnet,
                "yiz7bBUGQUJ4cTfUWqwwPq7g8XTc7ynEEw",
            ),
        ] {
            assert_eq!(
                first_receive_address_for_mnemonic(phrase, "", network)
                    .unwrap()
                    .to_string(),
                expected
            );
        }
        std::assert_matches!(
            first_receive_address_for_mnemonic(GIBBERISH, "", Network::Mainnet),
            Err(PlatformWalletError::InvalidParameter(_))
        );
    }

    #[test]
    fn should_derive_the_first_receive_address_of_the_passphrase_wallet() {
        for network in [Network::Mainnet, Network::Testnet] {
            let seed = Mnemonic::from_phrase(ENGLISH).unwrap().to_seed("TREZOR");
            let wallet = Wallet::from_seed(
                Seed::new(*seed),
                network,
                WalletAccountCreationOptions::Default,
            )
            .unwrap();
            let expected = wallet
                .accounts
                .all_accounts()
                .into_iter()
                .find(|account| {
                    account.account_type
                        == AccountType::Standard {
                            index: ChildIndex::ZERO,
                            standard_account_type: StandardAccountType::BIP44Account,
                        }
                })
                .expect("the default accounts hold BIP-44 account 0")
                .derive_address_at(AddressPoolType::External, 0, None)
                .unwrap();
            let with_passphrase =
                first_receive_address_for_mnemonic(ENGLISH, "TREZOR", network).unwrap();
            assert_eq!(with_passphrase, expected, "{network:?}");
            assert_ne!(
                with_passphrase,
                first_receive_address_for_mnemonic(ENGLISH, "", network).unwrap(),
                "{network:?}"
            );
        }
    }
}
