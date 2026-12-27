//! The platform address sync cursor is one fact in three parts: the height the next pass
//! catches up from, the time of the last scan (zero when a scan is owed), and the recent
//! block the last pass saw. The store keeps it as it is given.
//!
//! The wallet's own cursor takes each pass's as it is, so a store that kept the larger of
//! what it held and what arrived could end with a cursor the wallet never had: ahead of the
//! balance rows a pass wrote with a lower one, or without the zero timestamp that says a
//! scan is owed. A wallet opened from such a store would resume past changes it never
//! fetched. The sequences below are the cursors a wallet's passes produce
//! (`platform_addresses/cursor_tests.rs` in `platform-wallet` asserts that side).

use crate::common;

use common::{ensure_wallet_meta, fresh_persister, fresh_persister_with_mode, wid};
use platform_wallet::changeset::{
    PlatformAddressChangeSet, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use platform_wallet::wallet::platform_wallet::WalletId;
use platform_wallet_storage::{FlushMode, SqlitePersister, SqlitePersisterConfig};

type Cursor = (u64, u64, u64);

fn cursor_of(cursor: Cursor) -> PlatformWalletChangeSet {
    PlatformWalletChangeSet {
        platform_addresses: Some(PlatformAddressChangeSet {
            sync_height: Some(cursor.0),
            sync_timestamp: Some(cursor.1),
            last_known_recent_block: Some(cursor.2),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// The store, to bind after the directory guard it came with: a local declared later is
/// dropped first, so the store closes before its directory is removed, also when the test
/// fails.
fn closing_first(persister: SqlitePersister) -> SqlitePersister {
    persister
}

/// The cursor a wallet opened from the store would start with.
fn loaded(persister: &SqlitePersister, wallet_id: &WalletId) -> Cursor {
    let state = persister.load().expect("the store loads");
    let state = &state.platform_addresses[wallet_id];
    (
        state.sync_height,
        state.sync_timestamp,
        state.last_known_recent_block,
    )
}

/// A pass after a scan at a checkpoint behind the wallet's cursor can hand back a lower
/// height (its catch-up failed, which is not fatal). A scan that leaves an address unresolved
/// hands back a zero timestamp. A quiet pass hands back a zero recent block. The store holds
/// each as given, and a store opened again holds the last.
#[test]
fn should_keep_the_cursor_of_the_last_pass_as_it_was_given() {
    let (persister, tmp, path) = fresh_persister();
    let persister = closing_first(persister);
    let wallet = wid(0xC0);
    ensure_wallet_meta(&persister, &wallet);

    for cursor in [
        (1101, 1_700_000_100, 1100),
        // The height went back, and the pass saw no recent block.
        (1001, 1_700_000_050, 0),
        // A scan is owed.
        (1201, 0, 1200),
        (1301, 1_700_000_300, 1300),
        // And owed again, at a lower height.
        (1250, 0, 0),
    ] {
        persister
            .store(wallet, cursor_of(cursor))
            .expect("the cursor is stored");
        assert_eq!(loaded(&persister, &wallet), cursor);
    }

    drop(persister);
    let reopened = SqlitePersister::open(SqlitePersisterConfig::new(&path)).expect("reopens");
    assert_eq!(loaded(&reopened, &wallet), (1250, 0, 0));
    drop(reopened);
    drop(tmp);
}

/// A changeset that carries no cursor leaves the stored one, and one that carries a part of
/// it replaces that part alone.
#[test]
fn should_leave_the_parts_of_the_cursor_a_changeset_does_not_carry() {
    let (persister, _tmp, _path) = fresh_persister();
    let persister = closing_first(persister);
    let wallet = wid(0xC1);
    ensure_wallet_meta(&persister, &wallet);
    persister
        .store(wallet, cursor_of((1101, 1_700_000_100, 1100)))
        .expect("the cursor is stored");

    persister
        .store(
            wallet,
            PlatformWalletChangeSet {
                platform_addresses: Some(PlatformAddressChangeSet::default()),
                ..Default::default()
            },
        )
        .expect("a changeset without a cursor is stored");
    assert_eq!(loaded(&persister, &wallet), (1101, 1_700_000_100, 1100));

    persister
        .store(
            wallet,
            PlatformWalletChangeSet {
                platform_addresses: Some(PlatformAddressChangeSet {
                    sync_timestamp: Some(0),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .expect("a scan is owed");
    assert_eq!(loaded(&persister, &wallet), (1101, 0, 1100));
}

/// A store that buffers what it is given merges the changesets in the order they arrived, so
/// what it writes at the flush is the cursor of the last pass, not the largest of them.
#[test]
fn should_write_the_last_cursor_of_a_buffer_at_the_flush() {
    let (persister, _tmp, _path) = fresh_persister_with_mode(FlushMode::Manual);
    let persister = closing_first(persister);
    let wallet = wid(0xC2);
    ensure_wallet_meta(&persister, &wallet);
    persister.flush(wallet).expect("the wallet row is written");

    for cursor in [
        (1101, 1_700_000_100, 1100),
        (1301, 1_700_000_300, 1300),
        (1250, 0, 0),
    ] {
        persister
            .store(wallet, cursor_of(cursor))
            .expect("the cursor is buffered");
    }
    persister.flush(wallet).expect("the buffer is written");

    assert_eq!(loaded(&persister, &wallet), (1250, 0, 0));
}
