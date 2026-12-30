use super::*;
use crate::decision_proposals::tests::kotlin_signature_in;
use crate::golden_v16::check_or_write;
use dashcore::{OutPoint, Txid};
use platform_wallet::changeset::{ChainTruncation, PlatformWalletPersistence};
use platform_wallet_ffi::{FFIPersister, PersistenceCallbacks, PersistenceExtensionCallbacks};
use std::fmt::Write;

const STORE_RULES_NATIVE_KT: &str = include_str!(
    "../../../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/StoreRulesNative.kt"
);
const BRIDGE_KT: &str = include_str!(
    "../../../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/NativePersistenceBridge.kt"
);

fn txid(byte: u8) -> [u8; 32] {
    [byte; 32]
}

fn key(byte: u8, vout: u32) -> Vec<u8> {
    [&[byte; 32][..], &vout.to_le_bytes()].concat()
}

/// A store whose fork slot hands in fixed rows and keeps what it was told.
#[derive(Default)]
struct Host {
    rows: ChainForkRows,
    asks: usize,
    plans: Vec<Result<PackedPlan, PlanError>>,
}

/// The rounds of a fork at height 100 through `FFIPersister`: what the slot was told, and whether
/// the round was stored.
fn follow(rows: ChainForkRows, asks: usize) -> (Host, bool) {
    unsafe extern "C" fn begin(_: *mut c_void, _: *const u8) -> i32 {
        0
    }
    unsafe extern "C" fn end(_: *mut c_void, _: *const u8, _: bool) -> i32 {
        0
    }
    unsafe extern "C" fn slot(
        context: *mut c_void,
        _: *const u8,
        _: *const ChainTruncationFFI,
        planner: *mut ChainForkPlannerFFI,
    ) -> i32 {
        let host = &mut *context.cast::<Host>();
        for _ in 0..host.asks {
            let plan = host.rows.plan(planner);
            host.plans.push(plan);
        }
        i32::from(host.plans.iter().any(Result::is_err))
    }
    let mut host = Host {
        rows,
        asks,
        ..Default::default()
    };
    let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
        PersistenceCallbacks {
            context: ptr::addr_of_mut!(host).cast(),
            on_changeset_begin_fn: Some(begin),
            on_changeset_end_fn: Some(end),
            ..Default::default()
        },
        platform_wallet::changeset::PersistenceCapabilities::ATOMIC_CHANGESETS,
        PersistenceExtensionCallbacks {
            persist_chain_truncation: Some(slot),
            ..Default::default()
        },
    );
    let stored = persister
        .store_chain_truncation(
            [0x0A; 32],
            &ChainTruncation {
                height: 100,
                txids: vec![Txid::from_byte_array(txid(2))],
                unconfirmed_txids: Vec::new(),
                restored_outpoints: (0..4)
                    .map(|vout| OutPoint {
                        txid: Txid::from_byte_array(txid(1)),
                        vout,
                    })
                    .collect(),
            },
        )
        .is_ok();
    drop(persister);
    (host, stored)
}

/// Three replaced transactions, and three spenders of a restored coin each, so that a column
/// read out of step shows.
fn rows() -> ChainForkRows {
    ChainForkRows {
        replaced_txids: [txid(2), txid(3), txid(4)].concat(),
        replaced_flags: vec![0, FLAG_INSTANT_LOCK, FLAG_LOCKED_ASSET_LOCK],
        // In a block of the wallet's own, in one of another wallet's, and only locked.
        spender_txids: [txid(5), txid(6), txid(7)].concat(),
        spender_flags: vec![FLAG_WALLET_HAS_PART, 0, FLAG_LOCKED_ASSET_LOCK],
        spender_contexts: vec![2, 2, 0],
        spender_heights: vec![90, 90, 0],
        spender_coin_counts: vec![1, 1, 1],
        spender_coins: [key(1, 0), key(1, 1), key(1, 2)].concat(),
        spender_tx_lengths: vec![2, 0, 1],
        spender_tx_bytes: vec![1, 2, 3],
    }
}

#[test]
fn should_hand_rust_the_rows_as_the_store_packed_them() {
    let (host, stored) = follow(rows(), 1);
    assert!(stored);
    assert_eq!(
        host.plans,
        [Ok(PackedPlan {
            removed: txid(2).to_vec(),
            unconfirmed: [txid(3), txid(4)].concat(),
            unspent: [key(1, 1), key(1, 3)].concat(),
        })]
    );
}

#[test]
fn should_plan_one_fork_only_once() {
    let (host, stored) = follow(rows(), 2);
    assert!(host.plans[0].is_ok());
    assert!(host.plans[1].is_err());
    assert!(!stored);
}

#[test]
fn should_refuse_rows_whose_columns_do_not_fit() {
    type Change = fn(&mut ChainForkRows);
    let changes: [(&str, Change); 12] = [
        ("a cut txid", |rows| rows.replaced_txids.truncate(95)),
        ("replaced flags", |rows| rows.replaced_flags.truncate(2)),
        ("a cut spender", |rows| rows.spender_txids.truncate(95)),
        ("spender flags", |rows| rows.spender_flags.truncate(2)),
        ("contexts", |rows| rows.spender_contexts.truncate(2)),
        ("heights", |rows| rows.spender_heights.truncate(2)),
        ("coin counts", |rows| rows.spender_coin_counts.truncate(2)),
        ("a cut coin", |rows| rows.spender_coins.truncate(107)),
        ("a missing coin", |rows| rows.spender_coins.truncate(72)),
        ("a coin nobody counts", |rows| {
            rows.spender_coin_counts[2] = 0
        }),
        ("tx lengths", |rows| rows.spender_tx_lengths.truncate(2)),
        ("bytes nobody counts", |rows| rows.spender_tx_bytes.push(4)),
    ];
    for (what, change) in changes {
        let mut rows = rows();
        change(&mut rows);
        let (host, stored) = follow(rows, 1);
        assert!(host.plans[0].is_err(), "{what}");
        assert!(!stored, "{what}");
    }
}

/// The JVM tests load no library, so they answer from this table instead of a copy of the rules.
#[test]
fn should_keep_the_rule_table_the_kotlin_tests_answer_from() {
    let mut table = String::new();
    for stored in [0, 1, 2, 3, 9] {
        for bits in 0..8 {
            let (part, lock, asset_lock) = (bits & 4 != 0, bits & 2 != 0, bits & 1 != 0);
            let packed = pack_context(platform_wallet_shared_transaction_context(
                stored, part, lock, asset_lock,
            ));
            writeln!(
                table,
                "context {stored} {part} {lock} {asset_lock} {packed}"
            )
            .expect("writes to a string");
            for own in [true, false] {
                let counts = platform_wallet_shared_transaction_claim_counts(
                    own, stored, part, lock, asset_lock,
                );
                writeln!(
                    table,
                    "claim {own} {stored} {part} {lock} {asset_lock} {counts}"
                )
                .expect("writes to a string");
                for facts in 0..8 {
                    let (mined, took, row) = (facts & 4 != 0, facts & 2 != 0, facts & 1 != 0);
                    let settles = platform_wallet_sweep_winner_settles(
                        own, mined, took, row, stored, part, lock, asset_lock,
                    );
                    writeln!(
                        table,
                        "winner {own} {mined} {took} {row} {stored} {part} {lock} {asset_lock} \
                         {settles}"
                    )
                    .expect("writes to a string");
                }
            }
        }
        // The two heights against the fork's.
        for block in [-1, 0, 1] {
            for others in [-1, 0, 1] {
                let keeps = platform_wallet_shared_transaction_keeps_block(
                    stored,
                    (100 + block) as u32,
                    100,
                    (100 + others) as u32,
                );
                writeln!(table, "keeps {stored} {block} {others} {keeps}")
                    .expect("writes to a string");
            }
        }
    }
    for direction in [0, 1, 9] {
        for status in [0, 1, 2, 9] {
            let after = platform_wallet_dashpay_payment_status_after_fork(direction, status);
            writeln!(table, "payment {direction} {status} {after}").expect("writes to a string");
        }
    }
    check_or_write("store_rules.txt", table.as_bytes());
}

/// JNI binds an export by its name alone, so a drifted declaration would hand it wrong values.
#[test]
fn should_declare_the_rules_as_the_exports_take_them() {
    let signature = |name| kotlin_signature_in(STORE_RULES_NATIVE_KT, name);
    let types = |names: &[&str]| {
        names
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        signature("sharedTransactionContext"),
        (
            types(&["Int", "Boolean", "Boolean", "Boolean"]),
            "Int".to_string()
        )
    );
    assert_eq!(
        signature("sharedTransactionKeepsBlock"),
        (types(&["Int", "Int", "Int", "Int"]), "Boolean".to_string())
    );
    assert_eq!(
        signature("sweepWinnerSettles"),
        (
            types(&[
                "Boolean", "Boolean", "Boolean", "Boolean", "Int", "Boolean", "Boolean", "Boolean",
            ]),
            "Boolean".to_string()
        )
    );
    assert_eq!(
        signature("claimCounts"),
        (
            types(&["Boolean", "Int", "Boolean", "Boolean", "Boolean"]),
            "Boolean".to_string()
        )
    );
    assert_eq!(
        signature("dashpayPaymentStatusAfterFork"),
        (types(&["Int", "Int"]), "Int".to_string())
    );
}

/// The rows are read by field name and the flags by bit, which only a device would find drifted.
#[test]
fn should_read_the_fields_and_flags_the_kotlin_rows_declare() {
    let class = BRIDGE_KT
        .split_once("class ChainForkRowsData(")
        .and_then(|(_, rest)| rest.split_once("\n}\n"))
        .map(|(class, _)| class)
        .expect("the class is declared");
    let declared: Vec<(&str, &str)> = class
        .split("@JvmField val ")
        .skip(1)
        .filter_map(|field| field.split_once(','))
        .filter_map(|(field, _)| field.split_once(": "))
        .collect();
    let read: Vec<(&str, &str)> = include_str!("../chain_fork.rs")
        .split("(env, rows, \"")
        .zip(
            include_str!("../chain_fork.rs")
                .split("(env, rows, \"")
                .skip(1),
        )
        .filter_map(|(before, call)| {
            let kind = if before.ends_with("read_u32_array_field") {
                "IntArray"
            } else {
                "ByteArray"
            };
            call.split_once('"').map(|(name, _)| (name, kind))
        })
        .collect();
    assert_eq!(read, declared);
    for (name, flag) in [
        ("FLAG_INSTANT_LOCK", FLAG_INSTANT_LOCK),
        ("FLAG_LOCKED_ASSET_LOCK", FLAG_LOCKED_ASSET_LOCK),
        ("FLAG_WALLET_HAS_PART", FLAG_WALLET_HAS_PART),
    ] {
        assert!(
            class.contains(&format!("const val {name}: Int = {flag}\n")),
            "{name}"
        );
    }
}
