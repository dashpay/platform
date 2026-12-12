use super::*;

const WALLET: crate::wallet::platform_wallet::WalletId = [7u8; 32];

fn tag(address_index: u32) -> PlatformAddressTag {
    (WALLET, 0, address_index)
}

fn p2pkh(byte: u8) -> PlatformP2PKHAddress {
    PlatformP2PKHAddress::new([byte; 20])
}

fn funds(balance: u64, nonce: u32) -> AddressFunds {
    AddressFunds {
        balance,
        nonce,
        as_of_height: 0,
    }
}

#[test]
fn absent_previously_funded_address_emits_zero_entry() {
    let mut before = BTreeMap::new();
    before.insert(tag(0), funds(294_627_247_940, 5));

    let found = BTreeMap::new();
    let mut absent = BTreeSet::new();
    absent.insert((tag(0), p2pkh(1)));

    let entries = compute_address_balance_diff(&before, &found, &absent, 0);

    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(entry.wallet_id, WALLET);
    assert_eq!(entry.account_index, 0);
    assert_eq!(entry.address_index, 0);
    assert_eq!(entry.address, p2pkh(1));
    assert_eq!(entry.funds.balance, 0);
    assert_eq!(entry.funds.nonce, 0);
}

#[test]
fn absent_never_funded_address_emits_nothing() {
    let before = BTreeMap::new();
    let found = BTreeMap::new();
    let mut absent = BTreeSet::new();
    absent.insert((tag(0), p2pkh(1)));

    let entries = compute_address_balance_diff(&before, &found, &absent, 0);
    assert!(entries.is_empty());
}

#[test]
fn absent_zero_balance_nonzero_nonce_emits_zero_entry() {
    let mut before = BTreeMap::new();
    before.insert(tag(0), funds(0, 9));

    let found = BTreeMap::new();
    let mut absent = BTreeSet::new();
    absent.insert((tag(0), p2pkh(1)));

    let entries = compute_address_balance_diff(&before, &found, &absent, 0);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].funds.balance, 0);
    assert_eq!(entries[0].funds.nonce, 0);
}

#[test]
fn absent_default_funds_emits_nothing() {
    let mut before = BTreeMap::new();
    before.insert(tag(0), funds(0, 0));

    let found = BTreeMap::new();
    let mut absent = BTreeSet::new();
    absent.insert((tag(0), p2pkh(1)));

    let entries = compute_address_balance_diff(&before, &found, &absent, 0);
    assert!(entries.is_empty());
}

#[test]
fn found_changed_emitted_unchanged_skipped() {
    let mut before = BTreeMap::new();
    before.insert(tag(0), funds(100, 1)); // will change
    before.insert(tag(1), funds(200, 2)); // unchanged

    let mut found = BTreeMap::new();
    found.insert((tag(0), p2pkh(10)), funds(150, 2));
    found.insert((tag(1), p2pkh(20)), funds(200, 2));

    let absent = BTreeSet::new();

    let entries = compute_address_balance_diff(&before, &found, &absent, 0);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].address_index, 0);
    assert_eq!(entries[0].address, p2pkh(10));
    assert_eq!(entries[0].funds, funds(150, 2));
}

#[test]
fn address_in_both_found_and_absent_keeps_found_entry() {
    let mut before = BTreeMap::new();
    before.insert(tag(0), funds(100, 1));

    let mut found = BTreeMap::new();
    found.insert((tag(0), p2pkh(1)), funds(250, 2));

    let mut absent = BTreeSet::new();
    absent.insert((tag(0), p2pkh(1)));

    let entries = compute_address_balance_diff(&before, &found, &absent, 0);

    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].address, p2pkh(1));
    assert_eq!(entries[0].funds, funds(250, 2));
}

#[test]
fn found_and_absent_combine() {
    let mut before = BTreeMap::new();
    before.insert(tag(0), funds(50, 1)); // found, changes
    before.insert(tag(1), funds(999, 3)); // absent, was funded

    let mut found = BTreeMap::new();
    found.insert((tag(0), p2pkh(10)), funds(75, 2));

    let mut absent = BTreeSet::new();
    absent.insert((tag(1), p2pkh(20)));

    let mut entries = compute_address_balance_diff(&before, &found, &absent, 0);
    entries.sort_by_key(|e| e.address_index);

    assert_eq!(entries.len(), 2);

    // Found-and-changed entry.
    assert_eq!(entries[0].address_index, 0);
    assert_eq!(entries[0].funds, funds(75, 2));

    // Absent-zeroed entry.
    assert_eq!(entries[1].address_index, 1);
    assert_eq!(entries[1].address, p2pkh(20));
    assert_eq!(entries[1].funds, funds(0, 0));
}

#[test]
fn found_with_older_pin_is_not_emitted() {
    let mut before = BTreeMap::new();
    // Committed by the reconcile seam at the funding proof height.
    before.insert(
        tag(0),
        AddressFunds {
            balance: 9_985_071_720,
            nonce: 0,
            as_of_height: 379_731,
        },
    );
    let mut found = BTreeMap::new();
    // Scan against a lagging node: pre-funding value at an older pin.
    found.insert(
        (tag(0), p2pkh(0)),
        AddressFunds {
            balance: 0,
            nonce: 0,
            as_of_height: 379_728,
        },
    );
    let entries = compute_address_balance_diff(&before, &found, &BTreeSet::new(), 379_728);
    assert!(entries.is_empty());

    // A genuinely newer scan (same or later pin) still emits.
    found.insert(
        (tag(0), p2pkh(0)),
        AddressFunds {
            balance: 5,
            nonce: 1,
            as_of_height: 379_740,
        },
    );
    let entries = compute_address_balance_diff(&before, &found, &BTreeSet::new(), 379_740);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].funds.balance, 5);
}

#[test]
fn absent_with_older_checkpoint_is_not_emitted() {
    let mut before = BTreeMap::new();
    before.insert(
        tag(0),
        AddressFunds {
            balance: 9_985_071_720,
            nonce: 0,
            as_of_height: 379_731,
        },
    );
    let mut absent = BTreeSet::new();
    absent.insert((tag(0), p2pkh(0)));

    // Lagging checkpoint: no zeroing entry.
    let entries = compute_address_balance_diff(&before, &BTreeMap::new(), &absent, 379_728);
    assert!(entries.is_empty());

    // A checkpoint at/after the pin still zeroes (a real drain).
    let entries = compute_address_balance_diff(&before, &BTreeMap::new(), &absent, 379_731);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].funds.balance, 0);
    assert_eq!(entries[0].funds.as_of_height, 379_731);
}
