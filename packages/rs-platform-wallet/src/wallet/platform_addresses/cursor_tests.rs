//! The sync cursor is one fact in three parts: the height the next pass catches up from, the
//! time of the last scan (zero when the next pass has to scan again), and the recent block
//! the last pass saw. A pass that did work hands it to the wallet and to the store whole, as
//! the SDK returned it, so that a wallet opened from the store resumes where the wallet that
//! wrote it would have.

use std::collections::BTreeMap;

use dash_sdk::platform::address_sync::AddressSyncResult;
use key_wallet::PlatformP2PKHAddress;

use super::{
    lock_order_tests::{address_at, cursor, funds_at, manager, prove, register, seed_of},
    PlatformAddressTag,
};
use crate::{
    changeset::{Merge, PersistenceErrorKind, PlatformAddressChangeSet},
    wallet::PlatformWallet,
};

type Cursor = (u64, u64, u64);

fn pass(cursor: Cursor) -> AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress> {
    let mut result = AddressSyncResult::new();
    result.new_sync_height = cursor.0;
    result.new_sync_timestamp = cursor.1;
    result.last_known_recent_block = cursor.2;
    result
}

async fn end_a_pass(wallet: &PlatformWallet, returned: Cursor) {
    let mut guard = wallet.platform().provider.write().await;
    let provider = guard.as_mut().unwrap();
    wallet
        .platform()
        .finish_pass(
            provider,
            &BTreeMap::new(),
            &pass(returned),
            &Default::default(),
        )
        .await
        .unwrap();
}

async fn held(wallet: &PlatformWallet) -> Cursor {
    let (height, timestamp, recent_block) = cursor(wallet).await;
    (height, timestamp.unwrap_or(0), recent_block)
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
    let (manager, store) = manager();
    let wallet = register(&manager).await;
    let mut stored = PlatformAddressChangeSet::default();

    for returned in [
        (1101, 1_700_000_100, 1100),
        (1001, 1_700_000_050, 0),
        (1201, 0, 1200),
        (1301, 1_700_000_300, 1300),
        (1250, 0, 0),
    ] {
        let writes = store.address_writes();
        end_a_pass(&wallet, returned).await;

        assert_eq!(held(&wallet).await, returned);
        assert_eq!(store.address_writes(), writes + 1);
        stored.merge(store.last_address_write().unwrap());
        assert_eq!(in_the_store(&stored), returned);
    }
}

#[tokio::test]
async fn should_leave_the_cursor_after_a_pass_that_did_no_work() {
    let (manager, store) = manager();
    let wallet = register(&manager).await;
    end_a_pass(&wallet, (1101, 1_700_000_100, 1100)).await;
    let writes = store.address_writes();

    end_a_pass(&wallet, (0, 0, 0)).await;

    assert_eq!(held(&wallet).await, (1101, 1_700_000_100, 1100));
    assert_eq!(store.address_writes(), writes);
}

#[tokio::test]
async fn should_agree_with_the_store_again_after_a_write_the_store_refused() {
    let (manager, store) = manager();
    let wallet = register(&manager).await;
    let mut stored = PlatformAddressChangeSet::default();
    end_a_pass(&wallet, (1101, 1_700_000_100, 1100)).await;
    stored.merge(store.last_address_write().unwrap());

    store.refuse_next_address_write(PersistenceErrorKind::Fatal);
    let writes = store.address_writes();
    end_a_pass(&wallet, (1201, 0, 1200)).await;
    assert_eq!(held(&wallet).await, (1201, 0, 1200));
    assert_eq!(store.address_writes(), writes);
    assert_eq!(in_the_store(&stored), (1101, 1_700_000_100, 1100));

    end_a_pass(&wallet, (1150, 1_700_000_200, 0)).await;
    stored.merge(store.last_address_write().unwrap());
    assert_eq!(held(&wallet).await, (1150, 1_700_000_200, 0));
    assert_eq!(in_the_store(&stored), (1150, 1_700_000_200, 0));
}

#[tokio::test]
async fn should_store_the_first_position_with_the_balances_held_when_the_scan_restarts() {
    let (manager, store) = manager();
    let wallet = register(&manager).await;
    let address = address_at(&wallet, 0).await;
    let funded = funds_at(100, 0, 50);
    prove(&wallet, address, funded).await;
    end_a_pass(&wallet, (60, 1_700_000_000, 58)).await;

    wallet.platform().restart_scan().await.unwrap();

    let stored = store.last_address_write().unwrap();
    assert_eq!(
        (
            stored.sync_height,
            stored.sync_timestamp,
            stored.last_known_recent_block
        ),
        (Some(0), Some(0), Some(0))
    );
    let balances: Vec<_> = stored
        .addresses
        .iter()
        .map(|entry| (entry.address, entry.funds))
        .collect();
    assert_eq!(balances, vec![(address, funded)]);
    assert_eq!(held(&wallet).await, (0, 0, 0));
    assert_eq!(seed_of(&wallet, &address).await, Some(funded));
}
