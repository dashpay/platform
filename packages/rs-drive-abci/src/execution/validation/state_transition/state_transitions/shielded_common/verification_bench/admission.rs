use super::super::super::test_helpers::check_tx_errors;
use super::*;
#[cfg(unix)]
use nix::sys::{
    resource::{getrusage, UsageWho},
    time::TimeValLike,
};

use crate::error::{execution::ExecutionError, Error};
use crate::execution::check_tx::CheckTxLevel;
use crate::platform_types::check_tx_proof_verifier::CheckTxProofVerifier;
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use std::{
    sync::{
        mpsc::{channel, TryRecvError},
        Barrier,
    },
    thread,
};

#[cfg(unix)]
fn cpu_us() -> i64 {
    let usage = getrusage(UsageWho::RUSAGE_SELF).unwrap();
    usage.user_time().num_microseconds() + usage.system_time().num_microseconds()
}

fn submit(node: &Node, raw: &[u8]) -> (Instant, Instant, bool) {
    let start = Instant::now();
    let state = node.state.load();
    let platform = PlatformRef {
        drive: &node.drive,
        state: &state,
        config: &node.config,
        core_rpc: &node.core_rpc,
    };
    let result = node.check_tx(
        raw,
        CheckTxLevel::FirstTimeCheck,
        &platform,
        state.current_platform_version().unwrap(),
    );
    let end = Instant::now();
    let verified = match result {
        Ok(result) => {
            assert_invalid(&result.errors);
            true
        }
        Err(Error::Execution(ExecutionError::CheckTxProofVerificationBusy)) => false,
        Err(e) => panic!("unexpected CheckTx error: {e}"),
    };
    (start, end, verified)
}

// Only the block's own processing interval is timed. The background thread
// can finish one last call after the timer has stopped.
pub(super) fn alongside<T>(node: &Node, raw: &[u8], run: impl FnOnce() -> T) -> (T, usize) {
    let ready = Barrier::new(2);
    thread::scope(|scope| {
        let (stop, receiver) = channel::<()>();
        let start = &ready;
        let admission = scope.spawn(move || {
            start.wait();
            let mut calls = 0;
            while matches!(receiver.try_recv(), Err(TryRecvError::Empty)) {
                assert!(submit(node, raw).2);
                calls += 1;
            }
            calls
        });
        ready.wait();
        let result = run();
        drop(stop);
        let calls = admission.join().unwrap();
        assert!(calls > 0);
        (result, calls)
    })
}

fn wave(node: &Node, raw: &[u8], tasks: usize) -> (u64, Vec<(bool, u64)>) {
    let ready = Barrier::new(tasks);
    thread::scope(|scope| {
        let jobs: Vec<_> = (0..tasks)
            .map(|_| {
                scope.spawn(|| {
                    ready.wait();
                    submit(node, raw)
                })
            })
            .collect();
        let calls: Vec<_> = jobs.into_iter().map(|job| job.join().unwrap()).collect();
        let start = calls.iter().map(|c| c.0).min().unwrap();
        let end = calls.iter().map(|c| c.1).max().unwrap();
        let outcomes = calls
            .into_iter()
            .map(|(a, b, verified)| (verified, (b - a).as_nanos() as u64))
            .collect();
        ((end - start).as_nanos() as u64, outcomes)
    })
}

pub(super) fn measure(mut transfer: Transfer) {
    let mut node = setup_platform();
    set_pool_total_balance(&node, NOTE_VALUE * 16);
    insert_anchor_into_state(&node, &transfer.anchor);
    assert!(check_tx_errors(
        &node,
        &StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(transfer.clone()))
    )
    .is_empty());
    corrupt(&mut transfer.proof);
    let raw = encode(transfer);
    for permits in 1..=4 {
        node.platform.check_tx_proof_verifier = CheckTxProofVerifier::new(permits);
        for tasks in [1, 2, 4, 8] {
            wave(&node, &raw, tasks);
            let mut waves = Vec::new();
            let mut checked = Vec::new();
            let mut busy = Vec::new();
            #[cfg(unix)]
            let cpu_start = cpu_us();
            let wall_start = Instant::now();
            for _ in 0..20 {
                let (ns, outcomes) = wave(&node, &raw, tasks);
                waves.push(ns);
                for (verified, latency) in outcomes {
                    if verified {
                        checked.push(latency);
                    } else {
                        busy.push(latency);
                    }
                }
            }
            let wall_ns = wall_start.elapsed().as_nanos() as u64;
            #[cfg(unix)]
            let cpu = Some(cpu_us() - cpu_start);
            #[cfg(not(unix))]
            let cpu: Option<i64> = None;
            assert!(checked.len() >= waves.len());
            assert_eq!(checked.len() + busy.len(), tasks * waves.len());
            let rate = checked.len() as f64 * 1e9 / waves.iter().sum::<u64>() as f64;
            report(
                json!({
                    "path": "check_tx", "actions": 16, "bytes": raw.len(), "tasks": tasks,
                    "permits": permits, "process_cpu_us": cpu, "group_wall_ns": wall_ns,
                    "verified_per_s": rate, "busy": busy.len(), "waves_ns": waves,
                }),
                &checked,
            );
            if !busy.is_empty() {
                report(
                    json!({"path":"busy","actions":16,"tasks":tasks,"permits":permits}),
                    &busy,
                );
            }
        }
    }
}
