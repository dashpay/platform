//! The sync cursor is one fact in three parts: the height the next pass catches up from, the
//! time of the last scan (zero when the next pass has to scan again), and the recent block
//! the last pass saw. A pass that did work hands it to the wallet and to the store whole, as
//! the SDK returned it, so that a wallet opened from the store resumes where the wallet that
//! wrote it would have.
//!
//! `sqlite_platform_address_cursor.rs` in `platform-wallet-storage` runs the cursors of this
//! test through the SQLite store.

use std::collections::BTreeMap;

use dash_sdk::platform::address_sync::AddressSyncResult;
use key_wallet::PlatformP2PKHAddress;

use super::lock_order_tests::{cursor, manager, register};
use super::PlatformAddressTag;
use crate::changeset::{Merge, PlatformAddressChangeSet};
use crate::wallet::PlatformWallet;

type Cursor = (u64, u64, u64);

/// The result of a pass that returned `cursor` and changed no balance.
fn pass(cursor: Cursor) -> AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress> {
    let mut result = AddressSyncResult::new();
    result.new_sync_height = cursor.0;
    result.new_sync_timestamp = cursor.1;
    result.last_known_recent_block = cursor.2;
    result
}

/// Ends a pass that returned `returned`, as `sync_balances` does once the SDK is back.
async fn end_a_pass(wallet: &PlatformWallet, returned: Cursor) {
    let mut guard = wallet.platform().provider.write().await;
    let provider = guard.as_mut().expect("provider");
    wallet
        .platform()
        .finish_pass(
            provider,
            &BTreeMap::new(),
            &pass(returned),
            &Default::default(),
        )
        .await
        .expect("the pass ends");
}

/// The cursor the wallet holds.
async fn held(wallet: &PlatformWallet) -> Cursor {
    let (height, timestamp, recent_block) = cursor(wallet).await;
    (height, timestamp.unwrap_or(0), recent_block)
}

/// The cursor of a store that has taken `stored`, every changeset merged into the one before
/// it as a store that buffers its writes merges them.
fn in_the_store(stored: &PlatformAddressChangeSet) -> Cursor {
    (
        stored.sync_height.unwrap_or(0),
        stored.sync_timestamp.unwrap_or(0),
        stored.last_known_recent_block.unwrap_or(0),
    )
}

/// After every pass whose write the store took, the store holds the cursor the wallet holds:
/// when the height went back (a scan at a checkpoint behind the cursor whose catch-up failed,
/// which is not fatal), when the timestamp is zero (the scan left an address unresolved, so
/// the next pass has to scan), and when the pass saw no recent block.
///
/// Before, a zero part was left out of the write and the store kept the larger of each part.
/// The wallet took the pass's cursor as it was, so the two parted: the store kept a height
/// ahead of the rows the pass had written with a lower one, and never learned that a scan
/// was owed. A wallet opened from it resumed past changes it had not fetched.
#[tokio::test]
async fn should_hand_the_store_the_cursor_the_wallet_takes() {
    let (manager, store) = manager();
    let wallet = register(&manager).await;
    let mut stored = PlatformAddressChangeSet::default();

    for returned in [
        (1101, 1_700_000_100, 1100),
        // The height went back, and the pass saw no recent block.
        (1001, 1_700_000_050, 0),
        // A scan is owed.
        (1201, 0, 1200),
        (1301, 1_700_000_300, 1300),
        // And owed again, at a lower height.
        (1250, 0, 0),
    ] {
        let writes = store.address_writes();
        end_a_pass(&wallet, returned).await;

        assert_eq!(held(&wallet).await, returned);
        assert_eq!(store.address_writes(), writes + 1);
        stored.merge(store.last_address_write().expect("the pass's write"));
        assert_eq!(in_the_store(&stored), returned);
    }
}

/// A pass that did no work has no cursor: the SDK returns it with a zero height. It leaves
/// the wallet's cursor and writes nothing. Before, the wallet took the zeros and the store
/// kept what it had.
#[tokio::test]
async fn should_leave_the_cursor_after_a_pass_that_did_no_work() {
    let (manager, store) = manager();
    let wallet = register(&manager).await;
    end_a_pass(&wallet, (1101, 1_700_000_100, 1100)).await;
    let writes = store.address_writes();

    end_a_pass(&wallet, (0, 0, 0)).await;

    assert_eq!(held(&wallet).await, (1101, 1_700_000_100, 1100));
    assert_eq!(store.address_writes(), writes, "nothing to write");
}

/// A store that refuses a pass's write is behind the wallet until the next write, which
/// carries the whole cursor again: the two then agree. Opened in between, the store's cursor
/// is an earlier one of the wallet's, which only has more fetched.
#[tokio::test]
async fn should_agree_with_the_store_again_after_a_write_the_store_refused() {
    let (manager, store) = manager();
    let wallet = register(&manager).await;
    let mut stored = PlatformAddressChangeSet::default();
    end_a_pass(&wallet, (1101, 1_700_000_100, 1100)).await;
    stored.merge(store.last_address_write().expect("the pass's write"));

    store.refuse_next_address_write();
    let writes = store.address_writes();
    end_a_pass(&wallet, (1201, 0, 1200)).await;
    assert_eq!(held(&wallet).await, (1201, 0, 1200));
    assert_eq!(store.address_writes(), writes, "the write was refused");
    assert_eq!(in_the_store(&stored), (1101, 1_700_000_100, 1100));

    end_a_pass(&wallet, (1150, 1_700_000_200, 0)).await;
    stored.merge(store.last_address_write().expect("the pass's write"));
    assert_eq!(held(&wallet).await, (1150, 1_700_000_200, 0));
    assert_eq!(in_the_store(&stored), (1150, 1_700_000_200, 0));
}
