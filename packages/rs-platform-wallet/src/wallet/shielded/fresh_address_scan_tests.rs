//! Fresh shielded addresses (random diversifier indices) are discovered by scan and restored from seed.

use drive_proof_verifier::types::ShieldedEncryptedNote;
use tokio_util::sync::CancellationToken;

use super::cancelled_scan_tests::{
    chunked_pool, coordinator_over, host_note_values, note_to, WALLET,
};
use super::test_kit::test_keys;
use super::SubwalletId;

const FRESH_VALUES: [u64; 5] = [101, 102, 103, 104, 105];
const FOREIGN_VALUE: u64 = 999;

fn pool_to_fresh_addresses() -> (Vec<ShieldedEncryptedNote>, Vec<[u8; 43]>) {
    let drawer = test_keys(0x42, 0).viewing_keys();
    let foreign = test_keys(0x24, 0).viewing_keys();
    let mut notes = Vec::new();
    let mut addresses = Vec::new();
    for value in FRESH_VALUES {
        let address = drawer.fresh_address().expect("fresh address");
        addresses.push(address.to_raw_address_bytes());
        notes.push(note_to(address, value));
    }
    notes.push(note_to(foreign.default_address, FOREIGN_VALUE));
    (notes, addresses)
}

async fn scan_with_fresh_keys(notes: &[ShieldedEncryptedNote]) -> (Vec<u64>, u64) {
    let keys = test_keys(0x42, 0).viewing_keys();
    let sub = SubwalletId::new(WALLET, 0);
    let (sdk, _) = chunked_pool(&[notes.to_vec()]).await;
    let (coordinator, host, _dir) = coordinator_over(sdk, &keys).await;
    assert_eq!(
        coordinator
            .sync(true, &CancellationToken::new())
            .await
            .success_count(),
        1
    );
    let balance = coordinator
        .store()
        .read()
        .await
        .local_account_balance(sub)
        .unwrap()
        .spendable_credits;
    (host_note_values(&host, sub), balance)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn notes_to_fresh_addresses_are_found_by_scan_and_restored_from_seed() {
    let (notes, addresses) = pool_to_fresh_addresses();
    let expected_sum: u64 = FRESH_VALUES.iter().sum();

    let (live_values, live_balance) = scan_with_fresh_keys(&notes).await;
    assert_eq!(live_values, FRESH_VALUES.to_vec());
    assert_eq!(live_balance, expected_sum);

    let (restored_values, restored_balance) = scan_with_fresh_keys(&notes).await;
    assert_eq!(
        (restored_values, restored_balance),
        (live_values, live_balance)
    );

    let restored = test_keys(0x42, 0).viewing_keys();
    for address in &addresses {
        assert!(restored.is_own_recipient(address));
    }
}
