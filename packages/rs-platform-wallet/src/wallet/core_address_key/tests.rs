use super::*;
use crate::test_support::{
    mnemonic_wallet_manager, platform_wallet_in, test_platform_wallet_manager,
    TEST_FRENCH_MNEMONIC as FRENCH, TEST_PLATFORM_WALLET_MNEMONIC,
};
use crate::wallet::mnemonic::first_receive_address_for_mnemonic;
use key_wallet::account::StandardAccountType;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::{AccountType, Mnemonic};
use std::cell::Cell;
use std::convert::Infallible;
use tokio::runtime::Runtime;

/// A `master_key` callback that supplies `master` and counts its calls.
fn supply<'a>(
    master: &'a ExtendedPrivKey,
    calls: &'a Cell<u32>,
) -> impl FnOnce() -> Result<ExtendedPrivKey, Infallible> + 'a {
    move || {
        calls.set(calls.get() + 1);
        Ok(master.clone())
    }
}

#[test]
fn should_find_scanned_bip44_addresses_while_key_reveal_stays_pool_only() {
    let runtime = Runtime::new().unwrap();
    let (manager, wallet_id) = runtime.block_on(test_platform_wallet_manager());
    let wallet = runtime.block_on(manager.get_wallet(&wallet_id)).unwrap();
    let seed = Mnemonic::from_phrase(TEST_PLATFORM_WALLET_MNEMONIC)
        .unwrap()
        .to_seed("");
    let master = ExtendedPrivKey::new_master(Network::Testnet, &*seed).unwrap();
    let account_path = |account_type: AccountType| account_type.derivation_path(Network::Testnet);
    let bip44 = account_path(AccountType::Standard {
        index: ChildIndex::ZERO,
        standard_account_type: StandardAccountType::BIP44Account,
    });
    let at = |base: &DerivationPath, children: &[u32]| {
        let children: Vec<ChildNumber> = children
            .iter()
            .map(|i| ChildIndex::new(*i).map(ChildNumber::Normal).unwrap())
            .collect();
        base.extend(children)
    };
    let address_at = |path: &DerivationPath| {
        let key = master.derive_priv(path).unwrap();
        let public_key = PublicKey::new(ExtendedPubKey::from_priv(&key).public_key);
        Address::p2pkh(&public_key, Network::Testnet).to_string()
    };
    let calls = Cell::new(0);

    assert_eq!(
        wallet.bip44_account_xpub().unwrap(),
        ExtendedPubKey::from_priv(&master.derive_priv(&bip44).unwrap())
    );

    // Key reveal stays pool-only: a tracked address resolves, one past
    // the pool does not.
    let tracked = at(&bip44, &[0, 0]);
    let key = wallet
        .derive_core_address_private_key(&address_at(&tracked), supply(&master, &calls))
        .unwrap();
    assert_eq!(key.derivation_path, tracked);
    assert!(matches!(
        wallet.derive_core_address_private_key(
            &address_at(&at(&bip44, &[0, 299])),
            supply(&master, &calls)
        ),
        Err(CoreAddressKeyError::Wallet(
            PlatformWalletError::AddressNotFound(_)
        ))
    ));
    // The test wallet holds no private keys, so the found address asks
    // for the master key and the missing one does not.
    assert_eq!(calls.get(), 1);

    // The scan finds both chains up to its last index, and the key it
    // derives is the master's key at that path.
    for path in [
        at(&bip44, &[0, 0]),
        at(&bip44, &[0, 299]),
        at(&bip44, &[1, 250]),
    ] {
        let address = address_at(&path);
        assert_eq!(
            wallet.find_bip44_address_path(&address).unwrap(),
            Some(path.clone())
        );
        let key = wallet
            .bip44_address_private_key(&address, supply(&master, &calls))
            .unwrap();
        assert_eq!(key.derivation_path, path);
        assert_eq!(
            *key.private_key,
            *master.derive_priv(&path).unwrap().private_key.to_bytes()
        );
    }

    // A master key of another wallet derives a key that does not
    // control the address, and both routes refuse it. A failing key
    // source reaches the caller unchanged.
    let foreign_seed = Mnemonic::from_phrase(FRENCH).unwrap().to_seed("");
    let foreign_master = ExtendedPrivKey::new_master(Network::Testnet, &*foreign_seed).unwrap();
    let tracked_address = address_at(&tracked);
    for result in [
        wallet.derive_core_address_private_key(&tracked_address, supply(&foreign_master, &calls)),
        wallet.bip44_address_private_key(&tracked_address, supply(&foreign_master, &calls)),
    ] {
        assert!(matches!(
            result,
            Err(CoreAddressKeyError::Wallet(
                PlatformWalletError::KeyDerivation(_)
            ))
        ));
    }
    for result in [
        wallet.derive_core_address_private_key(&tracked_address, || Err("locked")),
        wallet.bip44_address_private_key(&tracked_address, || Err("locked")),
    ] {
        assert!(matches!(
            result,
            Err(CoreAddressKeyError::KeySource("locked"))
        ));
    }
    calls.set(0);

    // Past the bound, other accounts and another wallet are not found.
    let bip44_account_1 = account_path(AccountType::Standard {
        index: ChildIndex::new_const(1),
        standard_account_type: StandardAccountType::BIP44Account,
    });
    let bip32 = account_path(AccountType::Standard {
        index: ChildIndex::ZERO,
        standard_account_type: StandardAccountType::BIP32Account,
    });
    let voting = account_path(AccountType::ProviderVotingKeys);
    let foreign = first_receive_address_for_mnemonic(FRENCH, Network::Testnet).unwrap();
    for address in [
        address_at(&at(&bip44, &[0, 300])),
        address_at(&at(&bip44_account_1, &[0, 0])),
        address_at(&at(&bip32, &[0, 0])),
        address_at(&at(&voting, &[0])),
        foreign.to_string(),
    ] {
        assert_eq!(
            wallet.find_bip44_address_path(&address).unwrap(),
            None,
            "{address}"
        );
        assert!(matches!(
            wallet.bip44_address_private_key(&address, supply(&master, &calls)),
            Err(CoreAddressKeyError::Wallet(
                PlatformWalletError::AddressNotFound(_)
            ))
        ));
    }
    assert_eq!(calls.get(), 0);

    // A mainnet address on this testnet wallet, and no address at all.
    for address in ["XoJA8qE3N2Y3jMLEtZ3vcN42qseZ8LvFf5", "not an address"] {
        std::assert_matches!(
            wallet.find_bip44_address_path(address),
            Err(PlatformWalletError::AddressOperation(_))
        );
    }

    // A wallet without BIP-44 account 0 has no account xpub and cannot run
    // the scan, which is not the same as a scan that did not reach the
    // address.
    let no_bip44 = runtime
        .block_on(manager.create_wallet_from_seed_bytes(
            Network::Testnet,
            &foreign_seed,
            WalletAccountCreationOptions::None,
            Some(0),
        ))
        .unwrap();
    std::assert_matches!(
        no_bip44.bip44_account_xpub(),
        Err(PlatformWalletError::AccountNotFound(_))
    );
    std::assert_matches!(
        no_bip44.find_bip44_address_path(&tracked_address),
        Err(PlatformWalletError::AccountNotFound(_))
    );
    assert!(matches!(
        no_bip44.bip44_address_private_key(&tracked_address, supply(&master, &calls)),
        Err(CoreAddressKeyError::Wallet(
            PlatformWalletError::AccountNotFound(_)
        ))
    ));
    assert_eq!(calls.get(), 0);
}

/// A `master_key` callback for wallets that must never need one.
fn no_key_source() -> Result<ExtendedPrivKey, Infallible> {
    panic!("a wallet with resident keys called its key source")
}

#[test]
fn should_reveal_resident_keys_without_the_key_source() {
    let runtime = Runtime::new().unwrap();
    let (wallet_manager, wallet_id, _, address) =
        runtime.block_on(mnemonic_wallet_manager(TEST_PLATFORM_WALLET_MNEMONIC));
    let wallet = runtime.block_on(platform_wallet_in(wallet_manager, wallet_id));
    let seed = Mnemonic::from_phrase(TEST_PLATFORM_WALLET_MNEMONIC)
        .unwrap()
        .to_seed("");
    let master = ExtendedPrivKey::new_master(Network::Testnet, seed.as_ref()).unwrap();
    let path = AccountType::Standard {
        index: ChildIndex::ZERO,
        standard_account_type: StandardAccountType::BIP44Account,
    }
    .derivation_path(Network::Testnet)
    .extend([ChildNumber::Normal(ChildIndex::ZERO); 2]);
    let expected = master.derive_priv(&path).unwrap().private_key.to_bytes();

    let address = address.to_string();
    for key in [
        wallet.derive_core_address_private_key(&address, no_key_source),
        wallet.bip44_address_private_key(&address, no_key_source),
    ] {
        let key = key.unwrap();
        assert_eq!(key.derivation_path, path);
        assert_eq!(*key.private_key, *expected);
        let wif = DashPrivateKey::from_wif(&key.wif).unwrap();
        assert_eq!(wif.network, Network::Testnet);
        assert_eq!(*wif.inner.to_bytes(), *expected);
    }
}

#[test]
fn should_report_a_removed_wallet_as_missing() {
    let runtime = Runtime::new().unwrap();
    let (manager, wallet_id) = runtime.block_on(test_platform_wallet_manager());
    let wallet = runtime.block_on(manager.get_wallet(&wallet_id)).unwrap();
    let address =
        first_receive_address_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, Network::Testnet)
            .unwrap()
            .to_string();
    assert!(wallet.find_bip44_address_path(&address).unwrap().is_some());
    runtime.block_on(manager.remove_wallet(&wallet_id)).unwrap();

    std::assert_matches!(
        wallet.find_bip44_address_path(&address),
        Err(PlatformWalletError::WalletNotFound(_))
    );
    std::assert_matches!(
        wallet.bip44_account_xpub(),
        Err(PlatformWalletError::WalletNotFound(_))
    );
    let unused = || -> Result<ExtendedPrivKey, Infallible> { unreachable!() };
    assert!(matches!(
        wallet.bip44_address_private_key(&address, unused),
        Err(CoreAddressKeyError::Wallet(
            PlatformWalletError::WalletNotFound(_)
        ))
    ));
    assert!(matches!(
        wallet.derive_core_address_private_key(&address, unused),
        Err(CoreAddressKeyError::Wallet(
            PlatformWalletError::WalletNotFound(_)
        ))
    ));

    // The wallet can also go while `master_key` runs. Removing it there
    // would deadlock if the callback ran under the wallet-manager lock.
    let seed = Mnemonic::from_phrase(TEST_PLATFORM_WALLET_MNEMONIC)
        .unwrap()
        .to_seed("");
    let master = ExtendedPrivKey::new_master(Network::Testnet, seed.as_ref()).unwrap();
    for bip44 in [false, true] {
        let (manager, wallet_id) = runtime.block_on(test_platform_wallet_manager());
        let wallet = runtime.block_on(manager.get_wallet(&wallet_id)).unwrap();
        let remove_then_supply = || {
            runtime.block_on(manager.remove_wallet(&wallet_id)).unwrap();
            Ok::<_, Infallible>(master.clone())
        };
        let result = if bip44 {
            wallet.bip44_address_private_key(&address, remove_then_supply)
        } else {
            wallet.derive_core_address_private_key(&address, remove_then_supply)
        };
        assert!(
            matches!(
                result,
                Err(CoreAddressKeyError::Wallet(
                    PlatformWalletError::WalletNotFound(_)
                ))
            ),
            "bip44: {bip44}"
        );
    }
}
