//! Sync cursor persistence invariants: the three-part cursor `(height, timestamp, recent_block)`
//! is applied and persisted atomically as returned by the SDK whenever a pass performs work.

use std::collections::BTreeMap;

use dash_sdk::platform::address_sync::AddressSyncResult;
use key_wallet::PlatformP2PKHAddress;

use super::lock_order_tests::{cursor, manager, register};
use super::PlatformAddressTag;
use crate::changeset::{Merge, PlatformAddressChangeSet};
use crate::wallet::PlatformWallet;

type Cursor = (u64, u64, u64);

fn pass(c: Cursor) -> AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress> {
    let mut result = AddressSyncResult::new();
    result.new_sync_height = c.0;
    result.new_sync_timestamp = c.1;
    result.last_known_recent_block = c.2;
    result
}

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
        .expect("pass ends");
}

async fn held(wallet: &PlatformWallet) -> Cursor {
    let (h, ts, rb) = cursor(wallet).await;
    (h, ts.unwrap_or(0), rb)
}

fn in_the_store(stored: &PlatformAddressChangeSet) -> Cursor {
    (
        stored.sync_height.unwrap_or(0),
        stored.sync_timestamp.unwrap_or(0),
        stored.last_known_recent_block.unwrap_or(0),
    )
}

#[tokio::test]
async fn should_hand_the_store_the_cursor_the_wallet_takes() {
    let (mgr, store) = manager();
    let wallet = register(&mgr).await;
    let wid = wallet.wallet_id();
    let mut stored = PlatformAddressChangeSet::default();

    for returned in [
        (1101, 1_700_000_100, 1100),
        (1001, 1_700_000_050, 0),
        (1201, 0, 1200),
        (1301, 1_700_000_300, 1300),
        (1250, 0, 0),
    ] {
        let writes = store.address_writes(&wid);
        end_a_pass(&wallet, returned).await;
        assert_eq!(held(&wallet).await, returned);
        assert_eq!(store.address_writes(&wid), writes + 1);
        stored.merge(store.last_address_write(&wid).expect("write"));
        assert_eq!(in_the_store(&stored), returned);
    }
}

#[tokio::test]
async fn should_leave_the_cursor_after_a_pass_that_did_no_work() {
    let (mgr, store) = manager();
    let wallet = register(&mgr).await;
    let wid = wallet.wallet_id();
    end_a_pass(&wallet, (1101, 1_700_000_100, 1100)).await;
    let writes = store.address_writes(&wid);

    end_a_pass(&wallet, (0, 0, 0)).await;
    assert_eq!(held(&wallet).await, (1101, 1_700_000_100, 1100));
    assert_eq!(store.address_writes(&wid), writes);
}

#[tokio::test]
async fn should_agree_with_the_store_again_after_a_write_the_store_refused() {
    let (mgr, store) = manager();
    let wallet = register(&mgr).await;
    let wid = wallet.wallet_id();
    let mut stored = PlatformAddressChangeSet::default();
    end_a_pass(&wallet, (1101, 1_700_000_100, 1100)).await;
    stored.merge(store.last_address_write(&wid).expect("write"));

    store.refuse_next_address_write();
    let writes = store.address_writes(&wid);
    end_a_pass(&wallet, (1201, 0, 1200)).await;
    assert_eq!(held(&wallet).await, (1201, 0, 1200));
    assert_eq!(store.address_writes(&wid), writes);
    assert_eq!(in_the_store(&stored), (1101, 1_700_000_100, 1100));

    end_a_pass(&wallet, (1150, 1_700_000_200, 0)).await;
    stored.merge(store.last_address_write(&wid).expect("write"));
    assert_eq!(held(&wallet).await, (1150, 1_700_000_200, 0));
    assert_eq!(in_the_store(&stored), (1150, 1_700_000_200, 0));
}
