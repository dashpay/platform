#![allow(clippy::field_reassign_with_default)]

//! What one `store` writes, and in how many transactions.

use crate::common;

use std::collections::BTreeMap;

use common::{ensure_wallet_meta, fresh_persister, ro_conn, wid};

use key_wallet::bip32::ChildIndex;
use platform_wallet::changeset::{
    CoreChangeSet, PlatformWalletChangeSet, PlatformWalletPersistence,
};

fn core_with_height(synced_height: u32, last_processed_height: u32) -> CoreChangeSet {
    CoreChangeSet {
        synced_height: Some(synced_height),
        last_processed_height: Some(last_processed_height),
        ..Default::default()
    }
}

fn changeset(core: CoreChangeSet) -> PlatformWalletChangeSet {
    PlatformWalletChangeSet {
        core: Some(core),
        ..Default::default()
    }
}

/// A store is on disk when it returns.
#[test]
fn tc018_store_commits_inline() {
    let (persister, _tmp, path) = fresh_persister();
    let w = wid(2);
    ensure_wallet_meta(&persister, &w);
    persister
        .store(w, changeset(core_with_height(5, 5)))
        .unwrap();
    let n: i64 = ro_conn(&path)
        .query_row(
            "SELECT COUNT(*) FROM core_sync_state WHERE wallet_id = ?1",
            rusqlite::params![w.as_slice()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
}

///  (subset) — get_core_tx_record round-trips through `core_transactions`.
#[test]
fn tc001_get_core_tx_record_roundtrip() {
    use dashcore::blockdata::transaction::Transaction;
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};
    let (persister, _tmp, _path) = fresh_persister();
    let w = wid(0x50);
    ensure_wallet_meta(&persister, &w);
    let dummy_tx = Transaction {
        version: 3,
        lock_time: 0,
        input: vec![],
        output: vec![],
        special_transaction_payload: None,
    };
    let record = TransactionRecord::new(
        dummy_tx,
        key_wallet::account::AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: key_wallet::account::StandardAccountType::BIP44Account,
        },
        TransactionContext::InChainLockedBlock(BlockInfo::new(
            42,
            dashcore::BlockHash::from_byte_array([3u8; 32]),
            1735689600,
        )),
        TransactionType::Standard,
        TransactionDirection::Incoming,
        Vec::new(),
        Vec::new(),
        100,
    );
    let txid = record.txid;
    let mut cs = PlatformWalletChangeSet::default();
    cs.core = Some(CoreChangeSet {
        records: vec![record],
        ..Default::default()
    });
    persister.store(w, cs).unwrap();
    let got = persister.get_core_tx_record(w, &txid).unwrap();
    let got = got.expect("record present");
    assert_eq!(got.txid, txid);
    let info = got.context.block_info().expect("block info present");
    assert_eq!(info.height(), 42);
    let unknown = dashcore::Txid::from_byte_array([0u8; 32]);
    assert!(persister.get_core_tx_record(w, &unknown).unwrap().is_none());
}

/// `get_dpns_name_state` round-trips a stored marketplace row and is
/// scoped to all three of wallet / identity / normalized label.
///
/// This read is the DPNS marketplace departure path's durable fallback.
/// The Rust-side working set (`PlatformWalletInfo::dpns_name_states`) is
/// session-scoped and starts empty on every process start, so a name that
/// departs during the first sync pass after a restart can only recover the
/// `document_id` its removal delta needs from this table — otherwise the
/// row persisted here is orphaned for good.
///
/// The scoping assertions are the load-bearing ones: `sold` /
/// `transferred` rows are retained after a name leaves an identity, so a
/// lookup that dropped the identity (or wallet) predicate could hand back
/// a different document and remove the wrong row.
#[test]
fn dpns_name_state_lookup_round_trips_and_is_scoped() {
    use dpp::prelude::Identifier;
    use platform_wallet::changeset::{
        DpnsNameSaleStatus, DpnsNameStateChangeSet, DpnsNameStateEntry,
    };
    use platform_wallet::wallet::platform_wallet::WalletId;
    use platform_wallet_storage::SqlitePersister;

    fn entry(
        document_id: u8,
        identity: Identifier,
        label: &str,
        normalized_label: &str,
        status: DpnsNameSaleStatus,
    ) -> DpnsNameStateEntry {
        DpnsNameStateEntry {
            document_id: Identifier::from([document_id; 32]),
            wallet_identity_id: identity,
            label: label.to_string(),
            normalized_label: normalized_label.to_string(),
            normalized_parent_domain_name: "dash".to_string(),
            price: Some(5_000_000_000),
            status,
            created_at_ms: Some(1_700_000_000_000),
            updated_at_ms: None,
            transferred_at_ms: None,
            last_synced_at_ms: 1_800_000_000_000,
        }
    }

    fn store_rows(persister: &SqlitePersister, wallet: WalletId, rows: Vec<DpnsNameStateEntry>) {
        let mut names = DpnsNameStateChangeSet::default();
        for row in rows {
            names.names.insert(row.key(), row);
        }
        let mut cs = PlatformWalletChangeSet::default();
        cs.dpns_name_states = Some(names);
        persister.store(wallet, cs).expect("store dpns rows");
    }

    let (persister, _tmp, _path) = fresh_persister();
    let wallet = wid(0xD1);
    let other_wallet = wid(0xD2);
    ensure_wallet_meta(&persister, &wallet);
    ensure_wallet_meta(&persister, &other_wallet);

    let identity = Identifier::from([0xA1; 32]);
    let other_identity = Identifier::from([0xA2; 32]);

    // "Alice" normalizes to "a11ce"; "Bob" to "b0b".
    let target = entry(0x01, identity, "Alice", "a11ce", DpnsNameSaleStatus::Owned);
    let same_label_other_identity = entry(
        0x02,
        other_identity,
        "Alice",
        "a11ce",
        DpnsNameSaleStatus::Sold { to: identity },
    );
    let other_label = entry(0x03, identity, "Bob", "b0b", DpnsNameSaleStatus::Owned);
    let cross_wallet = entry(0x04, identity, "Alice", "a11ce", DpnsNameSaleStatus::Owned);

    store_rows(
        &persister,
        wallet,
        vec![
            target.clone(),
            same_label_other_identity.clone(),
            other_label.clone(),
        ],
    );
    store_rows(&persister, other_wallet, vec![cross_wallet.clone()]);

    // Full-row round-trip, every column reconstructed.
    assert_eq!(
        persister
            .get_dpns_name_state(wallet, &identity, "a11ce")
            .expect("lookup"),
        Some(target),
    );

    // Same label, different identity in the SAME wallet → that identity's
    // own (retained `Sold`) row, complete with its counterparty payload.
    assert_eq!(
        persister
            .get_dpns_name_state(wallet, &other_identity, "a11ce")
            .expect("lookup"),
        Some(same_label_other_identity),
    );

    // Same identity + label, different wallet → that wallet's row only.
    assert_eq!(
        persister
            .get_dpns_name_state(other_wallet, &identity, "a11ce")
            .expect("lookup")
            .map(|row| row.document_id),
        Some(cross_wallet.document_id),
    );

    // The predicate is the NORMALIZED label — the display label misses.
    assert!(persister
        .get_dpns_name_state(wallet, &identity, "Alice")
        .expect("lookup")
        .is_none());

    // A label this identity never held misses.
    assert!(persister
        .get_dpns_name_state(wallet, &identity, "car01")
        .expect("lookup")
        .is_none());

    // A wallet with no rows at all misses rather than erroring.
    assert!(persister
        .get_dpns_name_state(wid(0xD3), &identity, "a11ce")
        .expect("lookup")
        .is_none());
}

/// two wallets coexist without key collisions.
#[test]
fn tc015_two_wallets_in_one_db() {
    let (persister, _tmp, _path) = fresh_persister();
    let a = wid(0xA1);
    let b = wid(0xB2);
    ensure_wallet_meta(&persister, &a);
    ensure_wallet_meta(&persister, &b);
    // Distinct height per wallet so we can distinguish.
    persister
        .store(a, changeset(core_with_height(11, 11)))
        .unwrap();
    persister
        .store(b, changeset(core_with_height(22, 22)))
        .unwrap();
    let conn = persister.lock_conn_for_test();
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM core_sync_state", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 2);
    let h_a: i64 = conn
        .query_row(
            "SELECT synced_height FROM core_sync_state WHERE wallet_id = ?1",
            rusqlite::params![a.as_slice()],
            |row| row.get(0),
        )
        .unwrap();
    let h_b: i64 = conn
        .query_row(
            "SELECT synced_height FROM core_sync_state WHERE wallet_id = ?1",
            rusqlite::params![b.as_slice()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(h_a, 11);
    assert_eq!(h_b, 22);
}

/// One `store` is exactly one SQLite transaction, however many tables its changeset touches.
#[test]
fn tc023_one_store_is_one_transaction() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use dpp::prelude::Identifier;
    use key_wallet::Network;
    use platform_wallet::changeset::{TokenBalanceChangeSet, WalletMetadataEntry};

    let (persister, _tmp, _path) = fresh_persister();
    let w = wid(0x90);
    ensure_wallet_meta(&persister, &w);
    // token_balances FK targets identities(identity_id); seed the
    // identity so the cross-area flush passes that constraint.
    let owner = Identifier::from([0xA1u8; 32]);
    common::ensure_identity(&persister, owner.as_bytes(), Some(&w));
    let mut cs = PlatformWalletChangeSet::default();
    cs.core = Some(core_with_height(7, 7));
    cs.wallet_metadata = Some(WalletMetadataEntry {
        network: Network::Testnet,
        wallet_group_id: w,
        birth_height: 1,
    });
    let mut balances = BTreeMap::new();
    let token = Identifier::from([0xA2u8; 32]);
    balances.insert((owner, token), 9u64);
    cs.token_balances = Some(TokenBalanceChangeSet {
        balances,
        ..Default::default()
    });
    let commits = Arc::new(AtomicUsize::new(0));
    {
        let commits_clone = Arc::clone(&commits);
        let mut conn = persister.lock_conn_for_test();
        conn.commit_hook(Some(move || {
            commits_clone.fetch_add(1, Ordering::SeqCst);
            false
        }))
        .expect("install commit hook");
    }

    persister.store(w, cs).unwrap();

    // Remove the hook so the persister is reusable elsewhere.
    {
        let mut conn = persister.lock_conn_for_test();
        conn.commit_hook(None::<fn() -> bool>)
            .expect("remove commit hook");
    }

    assert_eq!(
        commits.load(Ordering::SeqCst),
        1,
        "expected exactly one COMMIT for the store, got {}",
        commits.load(Ordering::SeqCst)
    );
}
