use super::*;
use key_wallet::account::{AccountType, StandardAccountType};
use key_wallet::bip32::{ChildNumber, DerivationPath};
use key_wallet::managed_account::address_pool::{AddressState, PublicKeyType};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::ManagedWalletInfo;
use key_wallet::{Network, Wallet};

const BIP44_0: AccountType = AccountType::Standard {
    index: ChildIndex::ZERO,
    standard_account_type: StandardAccountType::BIP44Account,
};

/// The BIP44 account 0 external pool `ManagedWalletInfo::from_wallet`
/// pre-derives, with the key source that derives it.
fn external_pool() -> (AddressPool, KeySource) {
    let wallet = Wallet::from_seed_bytes(
        [7u8; 64],
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .expect("wallet from seed");
    let mut info = ManagedWalletInfo::from_wallet(&wallet, 0);
    let pool = info
        .accounts
        .standard_bip44_accounts
        .get_mut(&ChildIndex::ZERO)
        .expect("BIP44 account 0")
        .managed_account_type_mut()
        .address_pools_mut()
        .into_iter()
        .find(|pool| pool.pool_type() == AddressPoolType::External)
        .expect("external pool")
        .clone();
    (pool, wallet.key_source_for_account(BIP44_0))
}

/// The row a host persisted for `index` of `pool`, marked used.
fn used_row(pool: &AddressPool, key_source: &KeySource, index: u32) -> AddressInfo {
    let mut probe = pool.clone();
    derive_through(&mut probe, key_source, index).expect("derive the row's address");
    let mut row = probe.addresses()[&index].clone();
    row.state = AddressState::Used;
    row
}

fn next_index(pool: &AddressPool) -> u32 {
    pool.highest_generated().map_or(0, |highest| highest + 1)
}

#[test]
fn should_reject_a_hardened_target_before_deriving_addresses() {
    let (mut pool, key_source) = external_pool();
    let generated = pool.highest_generated();
    let addresses = pool.addresses().len();

    for key_source in [KeySource::NoKeySource, key_source] {
        for index in [1 << 31, u32::MAX] {
            let error = derive_through(&mut pool, &key_source, index)
                .expect_err("hardened targets cannot be derived from an xpub");

            assert!(matches!(error, KeyWalletError::Bip32(_)));
            assert_eq!(pool.highest_generated(), generated);
            assert_eq!(pool.addresses().len(), addresses);
        }
    }
}

#[test]
fn should_restore_a_row_past_the_derived_window_by_deriving_the_gap() {
    let (mut pool, key_source) = external_pool();
    let index = next_index(&pool) + 5;
    let row = used_row(&pool, &key_source, index);

    let outcome = restore_address_rows(
        &mut pool,
        &key_source,
        vec![row.clone()],
        GapRows::Available,
    );

    assert_eq!(
        outcome,
        AddressRowsRestore {
            restored: 1,
            refused: 0,
            highest_valid_index: Some(index),
        }
    );
    let restored = &pool.addresses()[&index];
    assert_eq!(restored.address, row.address);
    assert!(restored.is_used());
    assert_eq!(pool.highest_used(), Some(index));
    assert!((0..index).all(|i| pool.addresses().contains_key(&i)));
}

#[test]
fn should_refuse_a_gap_row_the_pool_cannot_derive() {
    let (mut pool, key_source) = external_pool();
    let index = next_index(&pool) + 5;
    let row = used_row(&pool, &key_source, index);
    let generated = pool.highest_generated();

    let outcome = restore_address_rows(
        &mut pool,
        &KeySource::NoKeySource,
        vec![row],
        GapRows::Available,
    );

    assert_eq!(
        outcome,
        AddressRowsRestore {
            restored: 0,
            refused: 1,
            highest_valid_index: Some(index),
        }
    );
    assert_eq!(pool.highest_generated(), generated);
    assert_eq!(pool.highest_used(), None);
}

#[test]
fn should_refuse_a_row_whose_gap_exceeds_the_fill_bound() {
    let (mut pool, key_source) = external_pool();
    let generated = pool.highest_generated();
    let mut row = pool.addresses()[&0].clone();
    let index = next_index(&pool) + MAX_RESTORE_GAP_FILL + 1;
    row.index = index;

    let outcome = restore_address_rows(&mut pool, &key_source, vec![row], GapRows::Available);

    assert_eq!(
        outcome,
        AddressRowsRestore {
            restored: 0,
            refused: 1,
            highest_valid_index: Some(index),
        }
    );
    assert_eq!(pool.highest_generated(), generated);
}

#[test]
fn should_refuse_gap_rows_once_the_pools_fill_budget_is_spent() {
    let (mut pool, key_source) = external_pool();
    let first = next_index(&pool) + MAX_RESTORE_GAP_FILL;
    let rows = vec![
        used_row(&pool, &key_source, first),
        used_row(&pool, &key_source, first + 2),
    ];

    let outcome = restore_address_rows(&mut pool, &key_source, rows, GapRows::Available);

    assert_eq!(
        outcome,
        AddressRowsRestore {
            restored: 1,
            refused: 1,
            highest_valid_index: Some(first + 2),
        }
    );
    assert_eq!(pool.highest_used(), Some(first));
}

#[test]
fn should_restore_rows_given_out_of_index_order() {
    let (mut pool, key_source) = external_pool();
    let first = next_index(&pool);
    let rows = vec![
        used_row(&pool, &key_source, first + 1),
        used_row(&pool, &key_source, first),
    ];

    let outcome =
        restore_address_rows(&mut pool, &KeySource::NoKeySource, rows, GapRows::Available);

    assert_eq!(
        outcome,
        AddressRowsRestore {
            restored: 2,
            refused: 0,
            highest_valid_index: Some(first + 1),
        }
    );
    assert_eq!(pool.highest_used(), Some(first + 1));
}

/// A row persisted before rows carried a key keeps the typed key the pool
/// pre-derived at its index; at an index with nothing pre-derived it stays
/// key-less rather than inventing one.
#[test]
fn should_keep_the_pre_derived_key_for_a_keyless_legacy_row() {
    let base: DerivationPath = vec![
        ChildNumber::Hardened(ChildIndex::new_const(9)),
        ChildNumber::Hardened(ChildIndex::new_const(1)),
        ChildNumber::Hardened(ChildIndex::new_const(3)),
    ]
    .into();
    let mut pool = AddressPool::new_without_generation(
        base,
        AddressPoolType::AbsentHardened,
        5,
        Network::Testnet,
    );
    let (external, key_source) = external_pool();
    let entry = |index: u32, key: Option<PublicKeyType>| {
        let mut info = external.addresses()[&index].clone();
        info.public_key = key;
        info
    };
    let bls = PublicKeyType::BLS(vec![0xE7; 48]);
    pool.insert(entry(7, Some(bls.clone())))
        .expect("store the pre-derived entry");

    let outcome = restore_address_rows(
        &mut pool,
        &key_source,
        vec![entry(7, None), entry(9, None)],
        GapRows::Available,
    );

    assert_eq!(outcome.refused, 0);
    assert_eq!(pool.addresses()[&7].public_key, Some(bls));
    assert_eq!(pool.addresses()[&9].public_key, None);
}

/// A gap fill stops at an address a corrupt row already holds at another
/// index, after deriving the addresses before it. In a pool whose usage
/// the chain cannot show those may hold keys already handed out.
#[test]
fn should_mark_used_the_addresses_a_failed_gap_fill_derived() {
    let (mut pool, key_source) = external_pool();
    let next = next_index(&pool);
    let mut corrupt = used_row(&pool, &key_source, next + 3);
    corrupt.index = next + 1;
    let rows = vec![corrupt, used_row(&pool, &key_source, next + 5)];

    let outcome = restore_address_rows(&mut pool, &key_source, rows, GapRows::Used);

    assert_eq!(
        outcome,
        AddressRowsRestore {
            restored: 1,
            refused: 1,
            highest_valid_index: Some(next + 5),
        }
    );
    assert_eq!(pool.highest_generated(), Some(next + 2));
    assert!(pool.addresses()[&(next + 2)].is_used());
}
