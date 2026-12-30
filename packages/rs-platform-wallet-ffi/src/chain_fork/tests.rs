use dashcore::consensus::encode::serialize;
use dashcore::{Transaction, TxIn};

use super::*;

fn txid(byte: u8) -> Txid {
    Txid::from_byte_array([byte; 32])
}

fn coin(byte: u8) -> OutPoint {
    OutPoint::new(txid(byte), 1)
}

fn replaced(byte: u8) -> ReplacedTransactionFFI {
    ReplacedTransactionFFI {
        txid: [byte; 32],
        has_instant_lock: false,
        funds_locked_asset_lock: false,
    }
}

fn spender(byte: u8) -> StoredSpenderFFI {
    StoredSpenderFFI {
        txid: [byte; 32],
        context: 0,
        block_height: 0,
        wallet_has_part: true,
        has_instant_lock: false,
        funds_locked_asset_lock: false,
        linked_coins: std::ptr::null(),
        linked_coins_count: 0,
        tx_bytes: std::ptr::null(),
        tx_bytes_len: 0,
    }
}

fn spending(coins: &[OutPoint]) -> Vec<u8> {
    serialize(&Transaction {
        version: 2,
        lock_time: 0,
        input: coins
            .iter()
            .map(|coin| TxIn {
                previous_output: *coin,
                ..Default::default()
            })
            .collect(),
        output: Vec::new(),
        special_transaction_payload: None,
    })
}

fn plan(
    planner: &mut ChainForkPlannerFFI,
    replaced: &[ReplacedTransactionFFI],
    spenders: &[StoredSpenderFFI],
) -> (PlatformWalletFFIResultCode, ChainForkPlanFFI) {
    let mut out = std::mem::MaybeUninit::uninit();
    unsafe {
        let result = platform_wallet_plan_chain_fork(
            planner,
            replaced.as_ptr(),
            replaced.len(),
            spenders.as_ptr(),
            spenders.len(),
            out.as_mut_ptr(),
        );
        (result.code, out.assume_init())
    }
}

fn txids(ptr: *const [u8; 32], count: usize) -> Vec<u8> {
    unsafe { items(ptr, count) }
        .unwrap()
        .iter()
        .map(|txid| txid[0])
        .collect()
}

#[test]
fn should_give_the_host_the_plan_rust_keeps() {
    let coins: Vec<OutPoint> = (0x10..0x16).map(coin).collect();
    let mut planner = ChainForkPlannerFFI::new(&ChainTruncation {
        height: 100,
        txids: vec![txid(1), txid(9)],
        unconfirmed_txids: vec![txid(2)],
        restored_outpoints: coins.clone(),
    });
    let linked = [OutPointFFI::from(&coins[4])];
    let bytes: Vec<Vec<u8>> = coins.iter().map(|coin| spending(&[*coin])).collect();
    let spends = |byte: u8, bytes: &[u8]| StoredSpenderFFI {
        tx_bytes: bytes.as_ptr(),
        tx_bytes_len: bytes.len(),
        ..spender(byte)
    };

    let (code, out) = plan(
        &mut planner,
        &[
            replaced(1),
            replaced(2),
            replaced(3),
            ReplacedTransactionFFI {
                has_instant_lock: true,
                ..replaced(4)
            },
            ReplacedTransactionFFI {
                funds_locked_asset_lock: true,
                ..replaced(5)
            },
        ],
        &[
            StoredSpenderFFI {
                context: 2,
                block_height: 100,
                ..spends(0x20, &bytes[0])
            },
            StoredSpenderFFI {
                context: 2,
                block_height: 101,
                ..spends(0x21, &bytes[1])
            },
            StoredSpenderFFI {
                has_instant_lock: true,
                ..spends(0x22, &bytes[2])
            },
            // Unconfirmed by its own row, settled by the asset lock it funds.
            StoredSpenderFFI {
                funds_locked_asset_lock: true,
                ..spends(0x23, &bytes[3])
            },
            StoredSpenderFFI {
                context: 2,
                block_height: 5,
                linked_coins: linked.as_ptr(),
                linked_coins_count: 1,
                ..spender(0x24)
            },
        ],
    );

    assert_eq!(code, PlatformWalletFFIResultCode::Success);
    assert_eq!(txids(out.removed_txids, out.removed_txids_count), [1, 3, 9]);
    assert_eq!(
        txids(out.unconfirmed_txids, out.unconfirmed_txids_count),
        [2, 4, 5]
    );
    let unspent: Vec<OutPoint> =
        unsafe { items(out.unspent_outpoints, out.unspent_outpoints_count) }
            .unwrap()
            .iter()
            .map(OutPoint::from)
            .collect();
    assert_eq!(unspent, [coins[1], coins[5]]);

    let kept = planner.into_plan().unwrap();
    assert_eq!(kept.removed, [txid(1), txid(3), txid(9)].into());
    assert_eq!(kept.unspent, unspent.into_iter().collect());
}

#[test]
fn should_plan_a_fork_once_and_keep_the_first_plan() {
    let mut planner = ChainForkPlannerFFI::new(&ChainTruncation::default());
    assert!(!planner.is_planned());
    assert_eq!(
        plan(&mut planner, &[replaced(1)], &[]).0,
        PlatformWalletFFIResultCode::Success
    );

    let (code, out) = plan(&mut planner, &[replaced(2)], &[]);

    assert_eq!(code, PlatformWalletFFIResultCode::ErrorInvalidParameter);
    assert!(out.removed_txids.is_null());
    assert_eq!(planner.into_plan().unwrap().removed, [txid(1)].into());
}

#[test]
fn should_refuse_a_count_at_a_null_pointer_and_plan_nothing() {
    let mut planner = ChainForkPlannerFFI::new(&ChainTruncation {
        restored_outpoints: vec![coin(1)],
        ..Default::default()
    });
    let mut out = std::mem::MaybeUninit::uninit();
    for (replaced_count, spenders_count) in [(1, 0), (0, 1)] {
        let code = unsafe {
            platform_wallet_plan_chain_fork(
                &mut planner,
                std::ptr::null(),
                replaced_count,
                std::ptr::null(),
                spenders_count,
                out.as_mut_ptr(),
            )
        }
        .code;
        assert_eq!(code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }
    for row in [
        StoredSpenderFFI {
            linked_coins_count: 1,
            ..spender(1)
        },
        StoredSpenderFFI {
            tx_bytes_len: 1,
            ..spender(1)
        },
    ] {
        let (code, _) = plan(&mut planner, &[], &[row]);
        assert_eq!(code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }
    let code = unsafe {
        platform_wallet_plan_chain_fork(
            std::ptr::null_mut(),
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            out.as_mut_ptr(),
        )
    }
    .code;
    assert_eq!(code, PlatformWalletFFIResultCode::ErrorNullPointer);
    assert!(planner.into_plan().is_none());
}

/// The rows cross by pointer, so a host reads and writes them by these offsets.
#[test]
#[cfg(target_pointer_width = "64")]
fn should_keep_the_layout_hosts_were_built_against() {
    use std::mem::{offset_of, size_of};
    assert_eq!(
        [
            offset_of!(ChainTruncationFFI, restored_outpoints),
            offset_of!(ChainTruncationFFI, restored_outpoints_count),
            size_of::<ChainTruncationFFI>(),
        ],
        [8, 16, 24]
    );
    assert_eq!(size_of::<ReplacedTransactionFFI>(), 34);
    assert_eq!(
        [
            offset_of!(StoredSpenderFFI, context),
            offset_of!(StoredSpenderFFI, block_height),
            offset_of!(StoredSpenderFFI, wallet_has_part),
            offset_of!(StoredSpenderFFI, has_instant_lock),
            offset_of!(StoredSpenderFFI, funds_locked_asset_lock),
            offset_of!(StoredSpenderFFI, linked_coins),
            offset_of!(StoredSpenderFFI, tx_bytes),
            size_of::<StoredSpenderFFI>(),
        ],
        [32, 36, 40, 41, 42, 48, 64, 80]
    );
    assert_eq!(size_of::<ChainForkPlanFFI>(), 48);
    assert_eq!(size_of::<SharedTransactionContextFFI>(), 8);
}

#[test]
fn should_run_a_hosts_fork_round_for_its_tests() {
    use std::os::raw::c_void;

    #[derive(Default)]
    struct Host {
        rc: i32,
        ends: Vec<bool>,
        released: usize,
    }
    unsafe extern "C" fn begin(_: *mut c_void, _: *const u8) -> i32 {
        0
    }
    unsafe extern "C" fn end(ctx: *mut c_void, _: *const u8, success: bool) -> i32 {
        (*ctx.cast::<Host>()).ends.push(success);
        0
    }
    unsafe extern "C" fn release(ctx: *mut c_void) {
        (*ctx.cast::<Host>()).released += 1;
    }
    unsafe extern "C" fn follow(
        ctx: *mut c_void,
        _: *const u8,
        _: *const ChainTruncationFFI,
        planner: *mut ChainForkPlannerFFI,
    ) -> i32 {
        plan(&mut *planner, &[replaced(5)], &[]);
        (*ctx.cast::<Host>()).rc
    }
    let run = |host: &mut Host, follows: bool| {
        let persistence = PersistenceCallbacks {
            context: std::ptr::from_mut(host).cast(),
            release_fn: Some(release),
            on_changeset_begin_fn: Some(begin),
            on_changeset_end_fn: Some(end),
            ..Default::default()
        };
        let extension = PersistenceCallbacksExtension {
            on_persist_chain_truncation_fn: follows.then_some(follow),
            ..Default::default()
        };
        let declared = PersistenceCapabilitiesFFI::from(
            platform_wallet::changeset::PersistenceCapabilities::ATOMIC_CHANGESETS,
        );
        let mut answer = false;
        let mut removed = IdentifierArray::empty();
        let named = [[1u8; 32]];
        let rc = unsafe {
            platform_wallet_test_host_chain_fork(
                &persistence,
                &declared,
                &extension,
                [42u8; 32].as_ptr(),
                100,
                named.as_ptr(),
                1,
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                &mut answer,
                &mut removed,
            )
        };
        let gone = txids(removed.items, removed.count);
        unsafe { crate::types::platform_wallet_identifier_array_free(&mut removed) };
        (rc, answer, gone)
    };

    let mut host = Host::default();
    assert_eq!(run(&mut host, true), (0, true, vec![1, 5]));
    assert_eq!(run(&mut host, false), (0, false, vec![]));
    host.rc = PLATFORM_WALLET_PERSIST_RC_TRANSIENT;
    assert_eq!(run(&mut host, true), (host.rc, false, vec![]));
    host.rc = 7;
    assert_eq!(run(&mut host, true), (1, false, vec![]));
    assert_eq!(host.ends, [true, false, false]);
    assert_eq!(host.released, 4);
}

/// Raw context, part and lock against what a host reads back. 9 is a context
/// this build does not know.
#[test]
fn should_give_a_host_the_context_a_row_has_for_one_wallet() {
    for (stored, part, lock, context) in [
        (0, true, false, 0),
        (0, false, true, 1),
        (1, false, false, 1),
        (2, true, false, 2),
        (2, true, true, 2),
        (2, false, false, 0),
        (2, false, true, 1),
        (3, true, false, 3),
        (3, false, false, 3),
        (9, true, false, 1),
        (9, false, false, 1),
    ] {
        let expected = SharedTransactionContextFFI {
            context,
            in_block: context >= 2,
            settled: context >= 1,
        };
        let case = format!("context {stored}, part {part}, lock {lock}");
        for by_asset_lock in [false, true] {
            assert_eq!(
                platform_wallet_shared_transaction_context(
                    stored,
                    part,
                    lock && !by_asset_lock,
                    lock && by_asset_lock
                ),
                expected,
                "{case}"
            );
        }
    }
}

#[test]
fn should_tell_a_host_when_a_shared_row_loses_its_block() {
    let keeps = platform_wallet_shared_transaction_keeps_block;
    assert!(keeps(2, 101, 100, 101), "another wallet has yet to follow");
    assert!(!keeps(2, 101, 100, 100), "no fork is coming for the others");
    assert!(keeps(2, 100, 100, 0), "the fork keeps the block");
    assert!(keeps(3, 101, 100, 0), "no fork replaces a chain lock");
    assert!(!keeps(9, 101, 100, 0), "an unknown context proves no block");
}

/// One restored coin and one spender of it, by what its row says.
#[test]
fn should_judge_a_spenders_block_for_the_forking_wallet() {
    for (context, part, lock, spent) in [
        (2, true, false, true),
        (2, false, false, false),
        (2, false, true, true),
        (3, false, false, true),
        (0, true, false, false),
        (0, false, true, true),
        (1, false, false, true),
        (9, false, false, true),
    ] {
        let mut planner = ChainForkPlannerFFI::new(&ChainTruncation {
            height: 110,
            restored_outpoints: vec![coin(1)],
            ..Default::default()
        });
        let bytes = spending(&[coin(1)]);
        let (code, _) = plan(
            &mut planner,
            &[],
            &[StoredSpenderFFI {
                context,
                block_height: 101,
                wallet_has_part: part,
                has_instant_lock: lock,
                tx_bytes: bytes.as_ptr(),
                tx_bytes_len: bytes.len(),
                ..spender(7)
            }],
        );
        assert_eq!(code, PlatformWalletFFIResultCode::Success);
        assert_eq!(
            planner.into_plan().unwrap().unspent.is_empty(),
            spent,
            "context {context}, part {part}, lock {lock}"
        );
    }
}

/// The facts reach the rule in their places: each one alone turns the answer.
#[test]
fn should_ask_whether_a_sweeps_winner_settles_with_every_fact_in_its_place() {
    let settles = platform_wallet_sweep_winner_settles;
    assert!(!settles(false, true, true, true, 2, false, false, false));
    assert!(settles(true, true, true, true, 2, false, false, false));
    assert!(settles(false, false, true, true, 2, false, false, false));
    assert!(settles(false, true, true, true, 3, false, false, false));
    assert!(settles(false, true, true, true, 2, true, false, false));
    assert!(settles(false, true, true, true, 2, false, true, false));
    assert!(settles(false, true, true, true, 2, false, false, true));
    // Without a row its context says nothing.
    assert!(!settles(false, true, true, false, 3, true, false, false));
    // A coin it did not take is gone by none of them, and still the own sweep's.
    assert!(!settles(false, false, false, true, 3, true, true, true));
    assert!(settles(true, true, false, true, 2, false, false, false));
}

#[test]
fn should_ask_whether_a_claim_counts_with_every_fact_in_its_place() {
    let counts = platform_wallet_shared_transaction_claim_counts;
    assert!(!counts(false, 2, false, false, false));
    assert!(counts(true, 2, false, false, false));
    assert!(counts(false, 0, false, false, false));
    assert!(counts(false, 2, true, false, false));
    assert!(counts(false, 2, false, true, false));
    assert!(counts(false, 2, false, false, true));
}
