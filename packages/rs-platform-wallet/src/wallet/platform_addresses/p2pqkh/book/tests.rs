use super::*;
use dpp::identity::KeyType;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Mnemonic;

const WALLET: WalletId = [7; 32];

// key-wallet's `derivation_hardened` test mnemonic
const MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

fn branch() -> P2pqkhAddressBranch {
    P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE)
}

fn hash(byte: u8) -> P2pqkhAddressHash {
    [byte; 32]
}

fn funds(balance: u64, nonce: u32, as_of_height: u64) -> AddressFunds {
    AddressFunds {
        balance,
        nonce,
        as_of_height,
    }
}

/// A book holding the addresses `[0; 32]`, `[1; 32]`, ... at the first `count` indexes.
fn book_of(count: u8) -> P2pqkhAddressBook {
    let mut book = P2pqkhAddressBook::default();
    for index in 0..count {
        assert!(book
            .insert_derived(branch().slot(index.into()), hash(index))
            .expect("a new slot"));
    }
    book
}

#[test]
fn should_derive_the_first_addresses_of_a_wallet_that_holds_its_seed() {
    let seed = Mnemonic::from_phrase(MNEMONIC)
        .expect("valid mnemonic")
        .to_seed("");
    let wallet = Wallet::from_seed_bytes(
        *seed,
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .expect("a wallet");
    let book = P2pqkhAddressBook::derive_for_wallet(&wallet).expect("derives");

    let accounts = wallet.accounts.platform_payment_accounts.len();
    assert!(accounts > 0);
    assert_eq!(book.len(), accounts * P2PQKH_GAP_LIMIT as usize);
    assert!(!book.needs_derivation());
    assert!(book.has_unproven());
    // The address dpp pins for this mnemonic is the first one.
    let first = book.first_unused(branch()).expect("an unused address");
    assert_eq!(first.slot, branch().slot(0));
    assert_eq!(
        hex::encode(first.hash),
        "d95bdf5e780ea9607d2ca93bdeb74b348c2dd029117f45ae91e44476db446d45"
    );
    assert!(book.contains(&first.address()));

    // Without its seed the wallet derives none.
    let mut seedless = wallet.clone();
    seedless.downgrade_to_external_signable();
    assert!(P2pqkhAddressBook::derive_for_wallet(&seedless)
        .expect("derives nothing")
        .is_empty());
}

#[test]
fn should_ask_for_the_gap_past_the_highest_used_address() {
    let mut book = P2pqkhAddressBook::default();
    assert_eq!(
        book.missing_indexes(branch()),
        (0..P2PQKH_GAP_LIMIT).collect::<Vec<_>>()
    );
    assert!(!book.needs_derivation(), "no branch is started");

    book = book_of(20);
    assert!(book.missing_indexes(branch()).is_empty());
    // An address that holds nothing and never spent is not used.
    book.apply_proven(&hash(3), funds(0, 0, 10));
    assert!(book.missing_indexes(branch()).is_empty());
    // Index 4 holds credits: the branch wants indexes up to 4 + 20.
    book.apply_proven(&hash(4), funds(1_000, 0, 10));
    assert_eq!(book.missing_indexes(branch()), (20..25).collect::<Vec<_>>());
    assert!(book.needs_derivation());
    // An emptied address that has spent is used too.
    book.apply_proven(&hash(9), funds(0, 2, 11));
    assert_eq!(book.missing_indexes(branch()), (20..30).collect::<Vec<_>>());
    // Another branch is asked for by itself.
    let slh_dsa = P2pqkhAddressBranch::new(0, KeyType::SLH_DSA_SHA2_128S);
    assert_eq!(book.missing_indexes(slh_dsa).len(), 20);
}

#[test]
fn should_ask_again_for_an_index_storage_lost() {
    let mut book = P2pqkhAddressBook::default();
    for index in [0u8, 1, 3] {
        book.restore(branch().slot(index.into()), hash(index), None, false);
    }
    let missing = book.missing_indexes(branch());
    assert_eq!(missing[0], 2);
    assert_eq!(missing.len(), 17);
}

#[test]
fn should_offer_the_lowest_address_that_was_never_used() {
    let mut book = book_of(3);
    assert_eq!(book.first_unused(branch()).map(|r| r.hash), Some(hash(0)));
    book.apply_proven(&hash(0), funds(5, 0, 1));
    book.apply_proven(&hash(1), funds(0, 1, 1));
    assert_eq!(book.first_unused(branch()).map(|r| r.hash), Some(hash(2)));
    book.apply_proven(&hash(2), funds(7, 0, 1));
    assert_eq!(book.first_unused(branch()), None);
    assert_eq!(
        book.balance(),
        P2pqkhBalance {
            proven: 12,
            unproven_addresses: 0
        }
    );
}

/// An address that was paid and then emptied looks, in its proven state, like one that
/// was never paid: its balance is zero, and so is its nonce once it is gone from
/// Platform's state. The marker remembers, so the address is not offered again and the
/// gap past it stays derived.
#[test]
fn should_remember_that_an_emptied_address_was_used() {
    let mut book = book_of(20);
    book.apply_proven(&hash(4), funds(1_000, 0, 10));
    // Spent in full: gone from state.
    assert_eq!(
        book.apply_proven(&hash(4), funds(0, 0, 11)),
        ProvenStateOutcome::Applied(branch().slot(4))
    );
    let emptied = book
        .records()
        .find(|record| record.hash == hash(4))
        .expect("the address");
    assert_eq!(emptied.balance(), Some(0));
    assert!(emptied.is_used());
    assert_eq!(book.missing_indexes(branch()), (20..25).collect::<Vec<_>>());

    for index in 0..4 {
        book.apply_proven(&hash(index), funds(1, 0, 12));
    }
    assert_eq!(book.first_unused(branch()).map(|r| r.hash), Some(hash(5)));
}

/// A proof older than the state the book holds does not change that state, but what it
/// shows of the address's past still counts: an address it shows funded was used.
#[test]
fn should_mark_an_address_used_from_a_proof_that_is_already_stale() {
    let mut book = book_of(1);
    book.apply_proven(&hash(0), funds(0, 0, 20));
    assert!(!book.records().next().expect("the address").is_used());
    assert_eq!(
        book.apply_proven(&hash(0), funds(700, 0, 15)),
        ProvenStateOutcome::StaleButMarkedUsed(branch().slot(0))
    );
    let record = book.records().next().expect("the address");
    assert_eq!(record.funds, Some(funds(0, 0, 20)));
    assert!(record.is_used());
    // Only once.
    assert_eq!(
        book.apply_proven(&hash(0), funds(700, 0, 15)),
        ProvenStateOutcome::Stale
    );

    // A transition's proof that is stale in that way still yields an entry, which
    // carries the marker and no funds.
    let mut book = book_of(1);
    book.apply_proven(&hash(0), funds(0, 0, 20));
    let mut address_infos = AddressInfos::new();
    let address = PlatformAddress::P2pqkh(hash(0));
    address_infos.insert(
        address,
        Some(dash_sdk::query_types::AddressInfo {
            address,
            nonce: 0,
            balance: 700,
        }),
    );
    let reconciliation = book.apply_address_infos(WALLET, &address_infos, 15);
    assert_eq!(reconciliation.stale_skipped, 1);
    assert_eq!(
        reconciliation.entries,
        vec![P2pqkhAddressEntry {
            wallet_id: WALLET,
            slot: branch().slot(0),
            hash: hash(0),
            funds: None,
            used: true,
        }]
    );
}

#[test]
fn should_tell_an_unproven_balance_from_an_empty_one() {
    let mut book = book_of(3);
    assert_eq!(
        book.balance(),
        P2pqkhBalance {
            proven: 0,
            unproven_addresses: 3
        }
    );
    assert!(!book.balance().is_complete());
    assert!(book.records().all(|record| record.balance().is_none()));

    book.apply_proven(&hash(0), funds(0, 0, 5));
    book.apply_proven(&hash(1), funds(40, 0, 5));
    assert_eq!(
        book.balance(),
        P2pqkhBalance {
            proven: 40,
            unproven_addresses: 1
        }
    );
    book.apply_proven(&hash(2), funds(0, 0, 5));
    assert!(book.balance().is_complete());
    assert_eq!(
        book.records().map(|r| r.balance()).collect::<Vec<_>>(),
        vec![Some(0), Some(40), Some(0)]
    );
}

#[test]
fn should_refuse_an_address_that_disagrees_with_the_book() {
    let mut book = book_of(2);
    assert!(!book
        .insert_derived(branch().slot(0), hash(0))
        .expect("the same address"));
    assert!(matches!(
        book.insert_derived(branch().slot(0), hash(9)),
        Err(PlatformWalletError::AddressOperation(_))
    ));
    assert!(matches!(
        book.insert_derived(branch().slot(5), hash(1)),
        Err(PlatformWalletError::AddressOperation(_))
    ));
    // A stored row that disagrees is left out, and what the book holds stays.
    assert!(!book.restore(branch().slot(0), hash(9), Some(funds(1, 0, 1)), true));
    assert_eq!(book.hash_at(branch().slot(0)), Some(hash(0)));
    assert_eq!(book.funds_of(&hash(9)), None);
    assert!(!book.records().next().expect("the address").is_used());
    assert_eq!(book.len(), 2);
}

#[test]
fn should_keep_the_later_of_two_proven_states() {
    let mut book = book_of(1);
    assert_eq!(
        book.apply_proven(&hash(8), funds(1, 0, 5)),
        ProvenStateOutcome::NotOwned
    );
    assert_eq!(
        book.apply_proven(&hash(0), funds(100, 0, 5)),
        ProvenStateOutcome::Applied(branch().slot(0))
    );
    assert_eq!(
        book.apply_proven(&hash(0), funds(100, 0, 5)),
        ProvenStateOutcome::Unchanged
    );
    // A state proven earlier does not undo a later one, whichever holds more.
    assert_eq!(
        book.apply_proven(&hash(0), funds(900, 0, 4)),
        ProvenStateOutcome::Stale
    );
    // A later state stands also when it holds fewer credits.
    assert_eq!(
        book.apply_proven(&hash(0), funds(40, 1, 6)),
        ProvenStateOutcome::Applied(branch().slot(0))
    );
    // At the same height the higher nonce is the later state.
    assert_eq!(
        book.apply_proven(&hash(0), funds(70, 0, 6)),
        ProvenStateOutcome::Stale
    );
    assert_eq!(
        book.apply_proven(&hash(0), funds(10, 2, 6)),
        ProvenStateOutcome::Applied(branch().slot(0))
    );
    assert_eq!(book.funds_of(&hash(0)), Some(funds(10, 2, 6)));
}

/// Forgetting the proven states leaves no height behind: a state proven at a lower height
/// afterwards, as on a chain that was started again, is taken.
#[test]
fn should_forget_proven_states_and_keep_the_addresses() {
    let mut book = book_of(2);
    book.apply_proven(&hash(0), funds(5, 0, 500));
    book.apply_proven(&hash(1), funds(0, 0, 500));
    assert!(!book.has_unproven());

    book.clear_funds();

    assert_eq!(book.len(), 2);
    assert!(book.has_unproven());
    assert_eq!(book.balance().proven, 0);
    assert_eq!(book.balance().unproven_addresses, 2);
    // The address that was paid is still known to have been used.
    assert!(book.records().next().expect("an address").is_used());
    assert_eq!(
        book.apply_proven(&hash(0), funds(7, 0, 20)),
        ProvenStateOutcome::Applied(branch().slot(0))
    );
    assert_eq!(book.funds_of(&hash(0)), Some(funds(7, 0, 20)));
}

#[test]
fn should_restore_a_stored_book_into_a_derived_one() {
    let mut stored = book_of(3);
    stored.apply_proven(&hash(1), funds(25, 0, 9));
    let mut book = book_of(2);
    assert_eq!(book.restore_from(&stored), 0);
    assert_eq!(book, stored);
    assert_eq!(book.entries(WALLET).len(), 3);
    assert_eq!(
        book.entries(WALLET)[1].funds,
        Some(funds(25, 0, 9)),
        "an entry carries the proven state"
    );
    assert!(book.entries(WALLET)[1].used);
}

/// A stored snapshot can be older than what a running wallet holds: the wallet was paid
/// or spent after the snapshot was written. Reading it in must not roll a balance back.
#[test]
fn should_not_roll_a_proven_state_back_when_an_older_snapshot_is_restored() {
    let mut book = book_of(2);
    book.apply_proven(&hash(0), funds(0, 3, 50));
    book.apply_proven(&hash(1), funds(900, 0, 50));

    let mut snapshot = book_of(2);
    snapshot.apply_proven(&hash(0), funds(700, 2, 40));
    snapshot.apply_proven(&hash(1), funds(100, 0, 40));
    assert_eq!(book.restore_from(&snapshot), 0);
    assert_eq!(book.funds_of(&hash(0)), Some(funds(0, 3, 50)));
    assert_eq!(book.funds_of(&hash(1)), Some(funds(900, 0, 50)));

    // A newer snapshot is taken.
    let mut newer = book_of(2);
    newer.apply_proven(&hash(1), funds(950, 0, 60));
    assert_eq!(book.restore_from(&newer), 0);
    assert_eq!(book.funds_of(&hash(1)), Some(funds(950, 0, 60)));
    // And a stored used marker is, whatever the stored funds say.
    let mut book = book_of(1);
    assert!(book.restore(branch().slot(0), hash(0), None, true));
    assert!(book.records().next().expect("the address").is_used());
}
