//! Regression coverage for [`collect_usage_deltas_from_accounts`] —
//! the matching/resolution seam that rebuilds `mark_address_used`
//! results the `WalletEvent` bus doesn't carry. Drives a real
//! `ManagedWalletInfo` through `check_core_transaction` (the same
//! mutating entry point SPV block processing uses) and then runs
//! the bridge's derivation over the post-mutation state, exactly
//! as the event adapter does at runtime.

use super::*;
use dashcore::{BlockHash, OutPoint, ScriptBuf, Transaction, TxIn, TxOut, Txid, Witness};
use key_wallet::account::{AccountType, StandardAccountType};
use key_wallet::bip32::ChildIndex;
use key_wallet::test_utils::TestWalletContext;
use key_wallet::transaction_checking::{BlockInfo, WalletTransactionChecker};

fn bip44_account_0() -> AccountType {
    AccountType::Standard {
        index: ChildIndex::ZERO,
        standard_account_type: StandardAccountType::BIP44Account,
    }
}

fn in_block(height: u32) -> TransactionContext {
    TransactionContext::InBlock(BlockInfo::new(
        height,
        BlockHash::from_slice(&[1u8; 32]).expect("valid block hash"),
        1_234_567_890,
    ))
}

/// A P2PKH script the wallet does not monitor, for counterparty
/// outputs. Built from the secp256k1 generator point.
fn foreign_script() -> ScriptBuf {
    const TEST_PUBKEY_G: [u8; 33] = [
        0x02, 0x79, 0xbe, 0x66, 0x7e, 0xf9, 0xdc, 0xbb, 0xac, 0x55, 0xa0, 0x62, 0x95, 0xce, 0x87,
        0x0b, 0x07, 0x02, 0x9b, 0xfc, 0xdb, 0x2d, 0xce, 0x28, 0xd9, 0x59, 0xf2, 0x81, 0x5b, 0x16,
        0xf8, 0x17, 0x98,
    ];
    let pubkey = dashcore::PublicKey::from_slice(&TEST_PUBKEY_G).expect("generator point is valid");
    dashcore::Address::p2pkh(&pubkey, key_wallet::Network::Testnet).script_pubkey()
}

fn spend_to(previous_output: OutPoint, script_pubkey: ScriptBuf, value: u64) -> Transaction {
    Transaction {
        version: 2,
        lock_time: 0,
        input: vec![TxIn {
            previous_output,
            script_sig: ScriptBuf::new(),
            sequence: 0xffffffff,
            witness: Witness::new(),
        }],
        output: vec![TxOut {
            value,
            script_pubkey,
        }],
        special_transaction_payload: None,
    }
}

/// An output paying a monitored BIP44 receive address must surface
/// as a marked-used entry (External pool, index 0, `used == true`)
/// and advance the account's external highest-used watermark to 0.
#[tokio::test]
async fn receive_output_marks_address_used_and_advances_highest_used() {
    let TestWalletContext {
        mut managed_wallet,
        mut wallet,
        receive_address,
        ..
    } = TestWalletContext::new_random();

    let funding_outpoint = OutPoint {
        txid: Txid::from_slice(&[2u8; 32]).expect("valid txid"),
        vout: 0,
    };
    let tx = spend_to(funding_outpoint, receive_address.script_pubkey(), 75_000);
    let result = managed_wallet
        .check_core_transaction(&tx, in_block(100_000), &mut wallet, true, true)
        .await;
    assert!(result.is_relevant, "fixture tx must match the wallet");

    let records: Vec<&TransactionRecord> = result.new_records.iter().collect();
    let (marked, highest) = collect_usage_deltas_from_accounts(&managed_wallet.accounts, &records);

    let entry = marked
        .iter()
        .find(|d| d.info.address == receive_address)
        .expect("receive address must be in the marked-used delta");
    assert_eq!(entry.account_type, bip44_account_0());
    assert_eq!(entry.pool_type, AddressPoolType::External);
    assert_eq!(entry.info.index, 0);
    assert!(matches!(entry.info.state, AddressState::Used));

    let watermarks = highest
        .get(&bip44_account_0())
        .expect("touched account must carry a highest-used snapshot");
    assert_eq!(watermarks.external, Some(0));
}

/// Spending a wallet-owned UTXO removes it from the live account
/// BEFORE the wallet event fires, so the replayed
/// `check_transaction` can no longer see the input match. The
/// spent address must still be captured — via the record's
/// `input_details`, which key-wallet populates pre-removal.
#[tokio::test]
async fn spent_input_address_is_captured_after_utxo_removal() {
    let TestWalletContext {
        mut managed_wallet,
        mut wallet,
        receive_address,
        ..
    } = TestWalletContext::new_random();

    // Fund the wallet at the receive address...
    let funding_outpoint = OutPoint {
        txid: Txid::from_slice(&[2u8; 32]).expect("valid txid"),
        vout: 0,
    };
    let fund_tx = spend_to(funding_outpoint, receive_address.script_pubkey(), 75_000);
    let fund_result = managed_wallet
        .check_core_transaction(&fund_tx, in_block(100_000), &mut wallet, true, true)
        .await;
    assert!(fund_result.is_relevant);

    // ...then spend that UTXO entirely to a foreign address. After
    // this call the funded outpoint is gone from the account's
    // live UTXO set.
    let spend_tx = spend_to(
        OutPoint {
            txid: fund_tx.txid(),
            vout: 0,
        },
        foreign_script(),
        74_000,
    );
    let spend_result = managed_wallet
        .check_core_transaction(&spend_tx, in_block(100_001), &mut wallet, true, true)
        .await;
    assert!(spend_result.is_relevant, "spend of our UTXO must match");

    // Derive usage deltas from the SPEND records only — the
    // funding record is deliberately excluded, so the only path to
    // the spent address is the record's own `input_details`.
    let records: Vec<&TransactionRecord> = spend_result
        .new_records
        .iter()
        .chain(spend_result.updated_records.iter())
        .collect();
    assert!(!records.is_empty(), "spend must produce a record");
    let (marked, highest) = collect_usage_deltas_from_accounts(&managed_wallet.accounts, &records);

    let entry = marked
        .iter()
        .find(|d| d.info.address == receive_address)
        .expect("spent-input address must be in the marked-used delta");
    assert_eq!(entry.pool_type, AddressPoolType::External);
    assert!(matches!(entry.info.state, AddressState::Used));
    // The foreign output must NOT resolve to any pool.
    assert!(
        marked.iter().all(|d| d.info.address != {
            dashcore::Address::from_script(&foreign_script(), key_wallet::Network::Testnet)
                .expect("foreign script is a valid P2PKH")
        }),
        "counterparty addresses must drop out at pool resolution"
    );
    assert_eq!(
        highest
            .get(&bip44_account_0())
            .expect("account touched via input details")
            .external,
        Some(0)
    );
}

/// `derive_spent_utxos`' script reconstruction must hold on the real
/// funding-then-spend path, not just on a hand-built `InputDetail`:
/// fund a receive address via `check_core_transaction`, spend that
/// UTXO, and check the derived spent UTXO's script against the
/// *original funding output's* script — the one `InputDetail.address`
/// was independently derived from via `Address::from_script`.
#[tokio::test]
async fn spent_utxo_script_matches_the_real_funding_output() {
    let TestWalletContext {
        mut managed_wallet,
        mut wallet,
        receive_address,
        ..
    } = TestWalletContext::new_random();
    let funding_script = receive_address.script_pubkey();

    let funding_outpoint = OutPoint {
        txid: Txid::from_slice(&[2u8; 32]).expect("valid txid"),
        vout: 0,
    };
    let fund_tx = spend_to(funding_outpoint, funding_script.clone(), 75_000);
    let fund_result = managed_wallet
        .check_core_transaction(&fund_tx, in_block(100_000), &mut wallet, true, true)
        .await;
    assert!(fund_result.is_relevant);

    let spent_outpoint = OutPoint {
        txid: fund_tx.txid(),
        vout: 0,
    };
    let spend_tx = spend_to(spent_outpoint, foreign_script(), 74_000);
    let spend_result = managed_wallet
        .check_core_transaction(&spend_tx, in_block(100_001), &mut wallet, true, true)
        .await;
    assert!(spend_result.is_relevant, "spend of our UTXO must match");

    let record = spend_result
        .new_records
        .iter()
        .chain(spend_result.updated_records.iter())
        .find(|r| !r.input_details.is_empty())
        .expect("spend must produce a record carrying the spent input's details");

    let spent = derive_spent_utxos(record);
    let spent_utxo = spent
        .iter()
        .find(|u| u.outpoint == spent_outpoint)
        .expect("derived spent UTXOs must include the funding outpoint");
    assert_eq!(
        spent_utxo.txout.script_pubkey, funding_script,
        "the derived script must match the real funding output's script, \
             not just round-trip through the address"
    );
}
