//! FFI bindings for asset lock sync/resume operations.

use crate::error::*;
use crate::handle::*;
use crate::runtime::{run_on_big_stack_thread, runtime};
use crate::{check_ptr, unwrap_option_or_return, unwrap_result_or_return};
use platform_wallet::wallet::asset_lock::AssetLockCatchUpReport;
use platform_wallet::PlatformWalletError;
use std::ffi::CString;
use std::os::raw::c_char;
use std::time::Duration;

const MAX_ASSET_LOCK_PROOF_SIZE_BYTES: usize = 16 * 1024 * 1024;

fn validate_asset_lock_proof_size(proof_len: usize) -> Result<(), PlatformWalletFFIResult> {
    if proof_len > MAX_ASSET_LOCK_PROOF_SIZE_BYTES {
        return Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!(
                "asset lock proof length {proof_len} exceeds the {MAX_ASSET_LOCK_PROOF_SIZE_BYTES}-byte limit"
            ),
        ));
    }
    Ok(())
}

/// Largest bound a caller may request, in seconds (one year).
///
/// The wait paths downstream build their deadline as
/// `Instant::now() + timeout`, which **panics** as soon as the resulting
/// instant is not representable — and a panic raised inside an
/// `extern "C"` frame aborts the host process rather than returning a
/// [`PlatformWalletFFIResult`]. `timeout_secs` arrives as an unrestricted
/// `u64`, so a caller passing `UInt64.max` (or any large sentinel) would
/// take the host down. Clamping is preferable to rejecting: every value
/// past this point already means "effectively forever" to a mobile host
/// that will not survive the wait anyway.
const MAX_TIMEOUT_SECS: u64 = 365 * 24 * 60 * 60;

/// Convert an FFI `timeout_secs` into the `Option<Duration>` the resume
/// path takes.
///
/// `0` declines to specify a bound — `resume_asset_lock` reads the
/// resulting `None` as "apply the recovery policy's own default" (see
/// the `# Timeouts` section on [`asset_lock_manager_resume`]). Anything
/// larger than [`MAX_TIMEOUT_SECS`] is clamped so the deadline
/// arithmetic downstream stays representable.
fn resume_timeout(timeout_secs: u64) -> Option<Duration> {
    (timeout_secs != 0).then(|| Duration::from_secs(timeout_secs.min(MAX_TIMEOUT_SECS)))
}

/// Records the bounds handed to `resume_asset_lock` on this thread.
///
/// The bound is otherwise unobservable from outside: it is consumed deep
/// inside the async resume, behind a manager handle, on a path that by
/// definition does not return until it expires. Recording it is what lets
/// the clamp be pinned on the **exported** paths rather than on the private
/// conversion helper — an entry point that converts `timeout_secs` some
/// other way, or drops the converted bound on its way to the manager,
/// records something different and fails the pins below instead of quietly
/// restoring the host abort an unrepresentable deadline causes in an
/// `extern "C"` frame.
///
/// Thread-local, so each test owns the record of the calls it made.
#[cfg(test)]
mod timeout_probe {
    use std::cell::RefCell;
    use std::time::Duration;

    thread_local! {
        static RECORDED: RefCell<Vec<Option<Duration>>> = const { RefCell::new(Vec::new()) };
    }

    pub(super) fn record(timeout: Option<Duration>) {
        RECORDED.with(|recorded| recorded.borrow_mut().push(timeout));
    }

    /// Everything recorded on this thread since the last take, in call order.
    pub(super) fn take() -> Vec<Option<Duration>> {
        RECORDED.with(|recorded| recorded.borrow_mut().drain(..).collect())
    }

    /// Append records taken on another thread, keeping their order.
    pub(super) fn extend(records: Vec<Option<Duration>>) {
        RECORDED.with(|recorded| recorded.borrow_mut().extend(records));
    }
}

/// [`run_on_big_stack_thread`] for the `resume_asset_lock` polls below.
///
/// Under `cfg(test)` it also carries the timeout probe's records back to
/// the calling thread: they are thread-local, `forwarded` runs on the big
/// stack, and the tests read them on the thread that called the exported
/// entry point.
fn resume_on_big_stack<T: Send>(f: impl FnOnce() -> T + Send) -> std::io::Result<T> {
    #[cfg(test)]
    {
        let (value, recorded) = run_on_big_stack_thread(|| {
            let value = f();
            (value, timeout_probe::take())
        })?;
        timeout_probe::extend(recorded);
        Ok(value)
    }
    #[cfg(not(test))]
    {
        run_on_big_stack_thread(f)
    }
}

/// Pass-through that records the bound under `cfg(test)`.
///
/// It stands **in the argument position** of the `resume_asset_lock` and
/// `catch_up_asset_lock` calls below rather than beside them, and that placement is the whole point: a
/// recording statement next to the call still records the right value when
/// the call itself is handed a different one, so the pin passes while the
/// clamp is gone. Being the argument, what is recorded is what is consumed
/// — there is no value in between to diverge.
#[cfg(test)]
fn forwarded(timeout: Option<Duration>) -> Option<Duration> {
    timeout_probe::record(timeout);
    timeout
}

/// Production twin of the `cfg(test)` recorder above: the identity, inlined
/// away. No ABI, no state, no branch.
#[cfg(not(test))]
#[inline(always)]
fn forwarded(timeout: Option<Duration>) -> Option<Duration> {
    timeout
}

/// Build an `OutPoint` from a 32-byte raw txid pointer and a vout.
///
/// **FFI invariant:** the `txid` parameter is typed `*const [u8; 32]`,
/// not `*const u8`. The `.expect("txid is 32 bytes")` below is sound
/// *only* because the type system pins the length. If a future caller
/// weakens the signature to `*const u8 + usize_len`, this panic
/// becomes reachable across the FFI boundary and must be replaced
/// with a fallible return. Don't relax the signature without
/// hardening the body.
fn parse_outpoint(txid: *const [u8; 32], vout: u32) -> dashcore::OutPoint {
    let txid_bytes = unsafe { *txid };
    dashcore::OutPoint {
        txid: dashcore::Txid::from_slice(&txid_bytes).expect("txid is 32 bytes"),
        vout,
    }
}

/// Resume a tracked asset lock from whatever stage it's at.
///
/// On success:
/// - `out_proof_bytes`/`out_proof_len`: bincode-encoded AssetLockProof
/// - `out_derivation_path`: NUL-terminated C string with the
///   credit-output derivation path (free with
///   `platform_wallet_string_free`).
///
/// Free proof bytes with `asset_lock_manager_free_proof_bytes`.
///
/// Unlike `asset_lock_manager_create_funded_proof`, this entry point
/// does **not** take a core signer handle — the resume path only
/// re-derives the proof and the credit-output derivation path from
/// the already-tracked lock state; signing the consume transition is
/// the next stage's responsibility (e.g.
/// [`crate::platform_wallet_register_identity_with_funding_signer`]).
///
/// # Recorded recipients
///
/// This export hands back the proof and key path of any tracked lock, with
/// no check of whom the lock was built to pay. A lock that records a
/// recipient (`has_identity_recipient` / `has_shielded_recipient` on the
/// tracked-lock lists) must be consumed only for that recipient: the record
/// is wallet policy, not something the signature enforces, and whoever holds
/// the key can sign the lock to anyone. To top up an identity from a tracked
/// lock, use
/// [`crate::platform_wallet_resume_identity_top_up_to_recorded_recipient_signer`],
/// which pays the identity the lock records and no other.
///
/// # Timeouts
///
/// `timeout_secs` bounds only the stages that still have to WAIT for a
/// proof: a `Built` / `Broadcast` row whose local record does not
/// already hold finality, plus the defensive proof-less
/// `RecoveredFromChain` fallback. Every other resume — a row carrying
/// an `InstantSendLocked` / `ChainLocked` proof, and a `Built` /
/// `Broadcast` row the local finality probe settles before any
/// transport work — returns without ever consulting it.
///
/// `timeout_secs == 0` does **not** request an unbounded wait — it
/// declines to specify one, and `resume_asset_lock` then applies the
/// recovery policy's own default: the 180s
/// `UNCONFIRMED_BROADCAST_PROOF_TIMEOUT` (sized to comfortably cover a
/// ~2.5min ChainLock) on every arm that waits for a proof — a `Built`
/// re-broadcast whatever the broadcaster answered, a `Broadcast` row,
/// and the defensive proof-less `RecoveredFromChain` fallback alike.
///
/// A resume cannot gather evidence that rules out a wait which never
/// ends. Even a positively ACCEPTED (`Ok`) re-broadcast only
/// establishes that the transaction reached the network: a sibling
/// spending the same outpoint may confirm the instant afterwards, and
/// from then on no proof for this transaction can arrive. The wait
/// cannot see that happen — it wakes on lock events and re-reads the
/// tracked funding transaction, and looks up where it was mined when the
/// record cannot prove it — so on a live manager an unbounded wait is a
/// `Notify` loop with no terminating event, which pins the calling
/// host thread until the manager cancels its finality waits
/// ([`platform_wallet_manager_cancel_pending_asset_lock_waits`](crate::platform_wallet_manager_cancel_pending_asset_lock_waits),
/// or destroy) rather than merely delaying an answer: the caller blocks
/// until the big-stack thread polling the resume below returns.
///
/// Expiry is non-destructive: the tracked row keeps its status, so a
/// proof arriving afterwards is returned by the very next resume
/// straight from the record, without waiting at all. On the `Built` /
/// `Broadcast` arms the expiry surfaces as
/// `TransactionBroadcastUnconfirmed`.
///
/// A `timeout_secs` in `1..=31_536_000` (one year) keeps its exact
/// semantics, `FinalityTimeout` included — the substitution above is
/// gated on the caller having declined to choose. Anything larger is
/// silently CLAMPED to one year rather than honoured or rejected: the
/// wait paths downstream build their deadline as `Instant::now() +
/// timeout` and panic on an unrepresentable instant, which in an
/// `extern "C"` frame aborts the host process. A caller passing
/// `UInt64.max` as an "effectively forever" sentinel therefore gets one
/// year, not forever.
#[no_mangle]
pub unsafe extern "C" fn asset_lock_manager_resume(
    handle: Handle,
    txid: *const [u8; 32],
    vout: u32,
    timeout_secs: u64,
    out_proof_bytes: *mut *mut u8,
    out_proof_len: *mut usize,
    out_derivation_path: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    // A panic must not unwind across this `extern "C"` frame: it can strike after the
    // asset lock reached the wire, so it becomes the ambiguous funding result.
    catch_funding_panic("asset-lock resume", || {
        asset_lock_manager_resume_inner(
            handle,
            txid,
            vout,
            timeout_secs,
            out_proof_bytes,
            out_proof_len,
            out_derivation_path,
        )
    })
}

/// Body of [`asset_lock_manager_resume`].
///
/// An ordinary Rust function, so a panic unwinds into [`catch_funding_panic`] instead of
/// across the C ABI.
///
/// # Safety
/// Identical contract to the export that calls it.
unsafe fn asset_lock_manager_resume_inner(
    handle: Handle,
    txid: *const [u8; 32],
    vout: u32,
    timeout_secs: u64,
    out_proof_bytes: *mut *mut u8,
    out_proof_len: *mut usize,
    out_derivation_path: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    check_ptr!(txid);
    check_ptr!(out_proof_bytes);
    check_ptr!(out_proof_len);
    check_ptr!(out_derivation_path);

    let out_point = parse_outpoint(txid, vout);
    let timeout = resume_timeout(timeout_secs);

    let option = ASSET_LOCK_MANAGER_STORAGE.with_item(handle, |manager| {
        // Big-stack polling, NOT bare `runtime().block_on`, for the same
        // reason as `asset_lock_manager_catch_up_blocking` below.
        resume_on_big_stack(|| {
            runtime().block_on(manager.resume_asset_lock(&out_point, forwarded(timeout)))
        })
    });
    let spawned = unwrap_option_or_return!(option);
    let result = match spawned {
        Ok(result) => result,
        Err(e) => {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorWalletOperation,
                format!("failed to spawn big-stack thread for asset-lock resume: {e}"),
            );
        }
    };
    let (proof, path) = unwrap_result_or_return!(result);
    // The resumed lock stays tracked: a failure to hand the result back is
    // `MaybeSent` and names no lock (the tracked asset-lock list offers it). Both fallible steps run before any out-parameter
    // is written, so a failure leaves nothing for the host to free.
    let bytes = match dpp::bincode::encode_to_vec(&proof, dpp::bincode::config::standard()) {
        Ok(bytes) => bytes,
        Err(e) => return super::lock_handoff_failure(handle, out_point, e.into()),
    };
    let path_c = match CString::new(path.to_string()) {
        Ok(path_c) => path_c,
        Err(e) => return super::lock_handoff_failure(handle, out_point, e.into()),
    };
    let len = bytes.len();
    let boxed = bytes.into_boxed_slice();
    *out_proof_bytes = Box::into_raw(boxed) as *mut u8;
    *out_proof_len = len;
    *out_derivation_path = path_c.into_raw();
    PlatformWalletFFIResult::ok()
}

/// Fire-and-forget variant of [`asset_lock_manager_resume`] for the
/// app-launch / app-foreground catch-up flow.
///
/// Calls `catch_up_asset_lock` internally and drops the returned
/// `(proof, derivation_path)` tuple — the chain-lock cascade that
/// `wait_for_proof` drives also queues an `AssetLockChangeSet` via
/// `attach_asset_lock_proof` that writes the row's status and
/// `proofBytes` back to SwiftData, which is the only payload the UI
/// needs. There's no proof or path to plumb out, so the FFI surface
/// stays free of out-params (and the matching free callbacks).
///
/// `catch_up_asset_lock` is `resume_asset_lock` except where that resume
/// would broadcast the lock's Core transaction for a payment Platform may
/// refuse at the protocol version the network runs, asked afresh, or where
/// that version cannot be read: such a lock is left as it is, nothing sent,
/// for the next catch-up or an explicit resume. This entry point returns
/// `ok` for it.
///
/// Returns `ok` on a successful proof resolution or for such a lock left
/// as it is, an error on timeout / wait failure. The Swift caller is
/// expected to schedule this on a background queue: the calling thread
/// blocks for the duration of the wait while the resume is polled on a
/// big-stack thread.
///
/// `out_report`, when not NULL, receives how a host that runs one catch-up
/// per stuck lock reports this result ([`AssetLockCatchUpReportFFI`]). The
/// wallet decides it; this export hands it over.
///
/// # Timeouts
///
/// Identical contract to [`asset_lock_manager_resume`], which this
/// delegates to: `timeout_secs == 0` selects the recovery policy's
/// default rather than an unbounded wait. That default is the 180s
/// `UNCONFIRMED_BROADCAST_PROOF_TIMEOUT`, and it applies to every arm
/// that waits for a proof — a `Built` re-broadcast whatever the
/// broadcaster answered, a `Broadcast` row, the defensive proof-less
/// `RecoveredFromChain` fallback. Pass a `timeout_secs` in
/// `1..=31_536_000` (one year) for a different upper bound; larger
/// values are clamped to one year, because the deadline arithmetic
/// downstream panics on an unrepresentable instant and that panic
/// aborts the host process from an `extern "C"` frame.
///
/// That policy is what makes this entry point safe to fan out at
/// launch. The catch-up sweep starts one call per stuck lock; when
/// zero meant "wait forever", a device that was offline (or an SPV
/// session that never connected), and equally a lock whose outpoint a
/// sibling transaction had already taken, turned each of those into a
/// permanently parked worker thread. Every arm is bounded now: expiry
/// simply ends the pass, leaving the row tracked and resumable, and
/// the next sweep picks up a proof that landed in between straight
/// from the record.
#[no_mangle]
pub unsafe extern "C" fn asset_lock_manager_catch_up_blocking(
    handle: Handle,
    txid: *const [u8; 32],
    vout: u32,
    timeout_secs: u64,
    out_report: *mut AssetLockCatchUpReportFFI,
) -> PlatformWalletFFIResult {
    // Until the wallet has answered, the class is the one of a failure of
    // this binding: a NULL `txid`, an invalid handle, a worker that could not
    // start and a panic all leave it in place.
    write_catch_up_report(out_report, AssetLockCatchUpReport::AfterPassLast);
    // A panic must not unwind across this `extern "C"` frame: it can strike after the
    // asset lock reached the wire, so it becomes the ambiguous funding result.
    catch_funding_panic("asset-lock catch-up", || {
        asset_lock_manager_catch_up_blocking_inner(handle, txid, vout, timeout_secs, out_report)
    })
}

/// Hand `report` to the host through `out_report`, when it asked for it.
///
/// # Safety
/// `out_report` must be NULL or valid for a write.
unsafe fn write_catch_up_report(
    out_report: *mut AssetLockCatchUpReportFFI,
    report: AssetLockCatchUpReport,
) {
    if !out_report.is_null() {
        out_report.write(report.into());
    }
}

/// Body of [`asset_lock_manager_catch_up_blocking`].
///
/// An ordinary Rust function, so a panic unwinds into [`catch_funding_panic`] instead of
/// across the C ABI.
///
/// # Safety
/// Identical contract to the export that calls it.
unsafe fn asset_lock_manager_catch_up_blocking_inner(
    handle: Handle,
    txid: *const [u8; 32],
    vout: u32,
    timeout_secs: u64,
    out_report: *mut AssetLockCatchUpReportFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(txid);

    let out_point = parse_outpoint(txid, vout);
    let timeout = resume_timeout(timeout_secs);

    tracing::info!(
        outpoint = %out_point,
        timeout_secs,
        "asset_lock_manager_catch_up_blocking: entered"
    );

    let option = ASSET_LOCK_MANAGER_STORAGE.with_item(handle, |manager| {
        // Big-stack polling, NOT bare `runtime().block_on`: hosts call this
        // from dispatch/concurrency threads with ~512 KB of stack, and an
        // unoptimized build of the `resume_asset_lock` poll chain needs
        // ~600 KB (a release build ~120 KB), a SIGBUS in the stack guard on
        // every launch that finds a Built/Broadcast lock. Same remedy as the
        // Sync Now entry points. `run_on_big_stack_thread` rather than
        // `block_on_worker` because the future borrows `manager` and
        // `out_point`, so it is not `'static`.
        resume_on_big_stack(|| {
            runtime().block_on(manager.catch_up_asset_lock(&out_point, forwarded(timeout)))
        })
    });
    let spawned = match option {
        Some(r) => r,
        None => {
            tracing::warn!(
                outpoint = %out_point,
                "asset_lock_manager_catch_up_blocking: invalid manager handle"
            );
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidHandle,
                "Manager handle invalid".to_string(),
            );
        }
    };
    let result = match spawned {
        Ok(result) => result,
        Err(e) => {
            tracing::warn!(
                outpoint = %out_point,
                error = %e,
                "asset_lock_manager_catch_up_blocking: failed to spawn big-stack thread"
            );
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorWalletOperation,
                format!("failed to spawn big-stack thread for asset-lock catch-up: {e}"),
            );
        }
    };
    match result {
        Ok(Some(_)) => {
            tracing::info!(
                outpoint = %out_point,
                "asset_lock_manager_catch_up_blocking: resume_asset_lock succeeded"
            );
            write_catch_up_report(out_report, AssetLockCatchUpReport::NotReported);
            PlatformWalletFFIResult::ok()
        }
        Ok(None) => {
            tracing::info!(
                outpoint = %out_point,
                "asset_lock_manager_catch_up_blocking: lock left as it is for an explicit resume"
            );
            write_catch_up_report(out_report, AssetLockCatchUpReport::NotReported);
            PlatformWalletFFIResult::ok()
        }
        Err(e) => {
            tracing::warn!(
                outpoint = %out_point,
                error = %e,
                "asset_lock_manager_catch_up_blocking: resume_asset_lock failed"
            );
            write_catch_up_report(out_report, AssetLockCatchUpReport::of_failure(&e));
            catch_up_error_result(e)
        }
    }
}

/// Recover a tracked asset lock from a serialized transaction.
///
/// Re-tracks the asset lock in memory so it can be resumed later.
/// The transaction must be a valid asset lock transaction with a
/// special transaction payload.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn asset_lock_manager_recover(
    handle: Handle,
    tx_bytes: *const u8,
    tx_bytes_len: usize,
    amount_duffs: u64,
    account_index: u32,
    funding_type: u32,
    identity_index: u32,
    txid: *const [u8; 32],
    vout: u32,
    proof_bytes: *const u8,
    proof_len: usize,
) -> PlatformWalletFFIResult {
    check_ptr!(tx_bytes);
    check_ptr!(txid);

    // Parse transaction
    let tx_data = std::slice::from_raw_parts(tx_bytes, tx_bytes_len);
    let tx: dashcore::Transaction =
        unwrap_result_or_return!(dashcore::consensus::deserialize(tx_data));

    let funding = unwrap_option_or_return!(super::build::parse_funding_type(funding_type));

    let out_point = parse_outpoint(txid, vout);

    // Parse optional proof
    let proof = if !proof_bytes.is_null() && proof_len > 0 {
        // A proof contains one Core transaction and, at most, one InstantLock;
        // 16 MiB is generous while matching the persisted-blob ceiling.
        unwrap_result_or_return!(validate_asset_lock_proof_size(proof_len));
        let data = std::slice::from_raw_parts(proof_bytes, proof_len);
        let (p, _) = unwrap_result_or_return!(dpp::bincode::decode_from_slice_untrusted(
            data,
            dpp::bincode::config::standard().with_limit::<MAX_ASSET_LOCK_PROOF_SIZE_BYTES>()
        ));
        Some(p)
    } else {
        None
    };

    let option = ASSET_LOCK_MANAGER_STORAGE.with_item(handle, |manager| {
        manager.recover_asset_lock_blocking(
            tx,
            amount_duffs,
            account_index,
            funding,
            identity_index,
            out_point,
            proof,
        );
    });
    unwrap_option_or_return!(option);
    PlatformWalletFFIResult::ok()
}

/// How a host reports the result of one catch-up when it runs a pass of them
/// (one per stuck lock) and has a single place to show an error: the mirror
/// of the wallet's [`AssetLockCatchUpReport`], which decides it.
///
/// The host shows the first [`Self::AtOnce`] result when it arrives. If the
/// pass ends with none shown, it shows one held-back result: the one with the
/// lowest value, the earliest of them on a tie.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetLockCatchUpReportFFI {
    /// Nothing to show: the catch-up succeeded, or the wallet reports
    /// nothing for its failure (the ordinary one: the lock is still waiting
    /// for its proof, stays tracked, and the next pass resumes it).
    NotReported = 0,
    /// Shown as soon as it arrives (a double-spend verdict).
    AtOnce = 1,
    /// Held back to the end of the pass (the input-cap refusal).
    AfterPass = 2,
    /// Held back behind [`Self::AfterPass`]. Also the class of a failure of
    /// this binding that no wallet error stands behind.
    AfterPassLast = 3,
}

impl From<AssetLockCatchUpReport> for AssetLockCatchUpReportFFI {
    fn from(report: AssetLockCatchUpReport) -> Self {
        match report {
            AssetLockCatchUpReport::NotReported => Self::NotReported,
            AssetLockCatchUpReport::AtOnce => Self::AtOnce,
            AssetLockCatchUpReport::AfterPass => Self::AfterPass,
            AssetLockCatchUpReport::AfterPassLast => Self::AfterPassLast,
        }
    }
}

/// The result a failed catch-up resume reports: the double-spend verdicts,
/// the input-cap refusal and a broadcast whose outcome is unknown keep their
/// typed codes, everything else folds into `ErrorWalletOperation`; every arm
/// keeps the error's payment class.
///
/// Whether and when a host shows the result is not read from this code: the
/// wallet decides it from the error ([`AssetLockCatchUpReport::of_failure`]),
/// and the catch-up export hands it over beside the result.
fn catch_up_error_result(e: PlatformWalletError) -> PlatformWalletFFIResult {
    // Read through the payment-class wrapper: a contested lock the
    // resume names no held lock for keeps its typed code.
    match e.dispatched_source() {
        // Double-spend verdicts route through the typed conversion
        // so the host receives the real code. In practice that is
        // always the provisional ErrorAssetLockInputContested
        // (48), which bounds the wait but keeps the lock for a
        // later retry: the resume never raises the terminal
        // ErrorAssetLockInputConflict (47), which stays reserved
        // for a finalized-ancestry proof the wallet cannot make.
        // 47 is matched anyway so the reserved code would cross
        // intact rather than flattening the day it ships.
        // Flattening either to ErrorWalletOperation would leave
        // the host with a spinner it can never resolve.
        //
        // The input-cap refusal (60) crosses typed for the same
        // reason: a lock over the cap is never re-sent, so every
        // catch-up of it ends here, and only the code tells the
        // host why this row will not complete.
        PlatformWalletError::AssetLockInputConflict { .. }
        | PlatformWalletError::AssetLockInputContested { .. }
        | PlatformWalletError::AssetLockTooManyInputs { .. } => e.into(),
        // The lock could not be sent again, or was sent with no answer
        // (no peers after the readiness wait, a re-broadcast refused before
        // dispatch), and an earlier attempt may still be on the network.
        // That is not a proof wait that merely ran out: folded into
        // ErrorWalletOperation it would read as one, and the host would
        // show nothing for a registration or top-up that is not moving.
        PlatformWalletError::TransactionBroadcastUnconfirmed(..) => e.into(),
        // The fold keeps the error's payment-delivery class, so a
        // proof wait that timed out still names the lock it holds.
        _ => PlatformWalletFFIResult::err_from_wallet_error(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            format!("{}", e),
            &e,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        asset_lock_manager_catch_up_blocking, asset_lock_manager_resume, catch_up_error_result,
        resume_timeout, timeout_probe, validate_asset_lock_proof_size,
        MAX_ASSET_LOCK_PROOF_SIZE_BYTES, MAX_TIMEOUT_SECS,
    };
    use crate::error::PlatformWalletFFIResultCode;
    use crate::handle::{Handle, ASSET_LOCK_MANAGER_STORAGE};
    use crate::runtime::runtime;
    use dashcore::{OutPoint, Transaction, TxIn, Txid};
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
    use platform_wallet::test_support::{test_platform_wallet_manager, NoopTestPersister};
    use platform_wallet::wallet::asset_lock::tracked::AssetLockStatus;
    use platform_wallet::PlatformWalletManager;
    use std::os::raw::c_char;
    use std::sync::Arc;
    use std::time::Duration;

    /// The clamp both exported paths must apply.
    fn one_year() -> Option<Duration> {
        Some(Duration::from_secs(MAX_TIMEOUT_SECS))
    }

    /// A handle over a real, wallet-backed `AssetLockManager`.
    ///
    /// A live manager is what makes these pins bite. `HandleStorage::with_item`
    /// runs its closure only for a handle it finds, so an absent handle returns
    /// before the entry point ever reaches `resume_asset_lock` — and a pin that
    /// observes the bound short of that call cannot tell a forwarded bound from
    /// a dropped one. The wallet tracks no asset locks, so the resume looks the
    /// outpoint up, fails `AssetLockNotTracked` and returns without waiting on
    /// anything.
    ///
    /// The returned manager owns the registered wallet and must be kept alive
    /// for the duration of the call.
    fn live_manager_handle() -> (Arc<PlatformWalletManager<NoopTestPersister>>, Handle) {
        runtime().block_on(async {
            let (manager, wallet_id) = test_platform_wallet_manager().await;
            let wallet = manager
                .get_wallet(&wallet_id)
                .await
                .expect("the manager just registered this wallet");
            let handle = ASSET_LOCK_MANAGER_STORAGE.insert(Arc::clone(wallet.asset_locks()));
            (manager, handle)
        })
    }

    /// Drive [`asset_lock_manager_resume`] against a live manager and report
    /// the bound it forwarded alongside its result code.
    ///
    /// Called from the plain test thread: the exported entry point blocks
    /// synchronously while `resume_asset_lock` is polled on the scoped
    /// big-stack thread. Do not invoke it from an outer `block_on`.
    fn resume_extern_with(
        handle: Handle,
        timeout_secs: u64,
    ) -> (PlatformWalletFFIResultCode, Vec<Option<Duration>>) {
        let _ = timeout_probe::take();
        let txid = [7u8; 32];
        let mut proof_bytes: *mut u8 = std::ptr::null_mut();
        let mut proof_len: usize = 0;
        let mut derivation_path: *mut c_char = std::ptr::null_mut();

        let result = unsafe {
            asset_lock_manager_resume(
                handle,
                &txid,
                0,
                timeout_secs,
                &mut proof_bytes,
                &mut proof_len,
                &mut derivation_path,
            )
        };

        (result.code, timeout_probe::take())
    }

    /// Drive [`asset_lock_manager_catch_up_blocking`], as above.
    fn catch_up_extern_with(
        handle: Handle,
        timeout_secs: u64,
    ) -> (PlatformWalletFFIResultCode, Vec<Option<Duration>>) {
        let _ = timeout_probe::take();
        let txid = [7u8; 32];

        let result = unsafe {
            asset_lock_manager_catch_up_blocking(
                handle,
                &txid,
                0,
                timeout_secs,
                std::ptr::null_mut(),
            )
        };

        (result.code, timeout_probe::take())
    }

    /// The clamp has to hold on the ABI itself, not just in the helper.
    ///
    /// `asset_lock_manager_resume` is one of the two symbols a host can
    /// actually reach, and the conversion helper is private: an entry point
    /// that stops routing `timeout_secs` through it — or that grows a third
    /// conversion of its own, or hands the manager something else entirely —
    /// restores the host abort while every helper test stays green. So
    /// exercise the exported symbol with the sentinel hosts really pass
    /// (`UInt64.max`), against a manager that actually consumes the bound, and
    /// pin what arrives there.
    #[test]
    fn the_exported_resume_clamps_an_extreme_timeout() {
        let (_manager, handle) = live_manager_handle();

        let (code, recorded) = resume_extern_with(handle, u64::MAX);

        assert_eq!(
            code,
            PlatformWalletFFIResultCode::ErrorAssetLockNotTracked,
            "the resume must have run — this code comes from inside \
             `resume_asset_lock`, past the handle lookup, so the bound below \
             is one the manager was really called with"
        );
        assert_eq!(
            recorded,
            vec![one_year()],
            "the exported resume must hand the manager `UInt64.max` clamped to \
             one year"
        );
        let bound = recorded[0].expect("a non-zero request is bounded");
        // The arithmetic downstream. Aborts the host, from an `extern "C"`
        // frame, on an unrepresentable instant.
        let _deadline = std::time::Instant::now() + bound;

        ASSET_LOCK_MANAGER_STORAGE.remove(handle);
    }

    /// Same contract on the launch catch-up symbol, which is the one the
    /// hosts fan out at app start — and therefore the one that takes the
    /// process down if its bound is unrepresentable.
    #[test]
    fn the_exported_catch_up_clamps_an_extreme_timeout() {
        let (_manager, handle) = live_manager_handle();

        let (code, recorded) = catch_up_extern_with(handle, u64::MAX);

        assert_eq!(
            code,
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            "the catch-up maps every resume failure it does not pass through \
             typed to this one code, so this proves the resume ran rather than \
             the handle lookup missing"
        );
        assert_eq!(
            recorded,
            vec![one_year()],
            "the exported catch-up must hand the manager `UInt64.max` clamped \
             to one year"
        );
        let bound = recorded[0].expect("a non-zero request is bounded");
        let _deadline = std::time::Instant::now() + bound;

        ASSET_LOCK_MANAGER_STORAGE.remove(handle);
    }

    /// The launch catch-up must hand the host the typed input-cap refusal,
    /// not the generic code every other resume failure flattens to: the
    /// row is never re-sent, so this code is all the host learns about it.
    /// The row is tracked the way a restored one is, over a transaction
    /// with one input more than the cap. It carries no asset-lock payload:
    /// the resume asks only DPP's input check, which reads the input count
    /// and nothing else.
    #[test]
    fn should_keep_a_contested_lock_typed_when_the_resume_names_no_held_lock() {
        use platform_wallet::PlatformWalletError;
        let contested = PlatformWalletError::AssetLockInputContested {
            out_point: OutPoint::new(Txid::from_byte_array([1u8; 32]), 0),
            input: OutPoint::new(Txid::from_byte_array([2u8; 32]), 1),
            spent_by: Txid::from_byte_array([3u8; 32]),
            height: None,
        };
        let wrapped = PlatformWalletError::PaymentAlreadyDispatched {
            held_lock: None,
            source: Box::new(contested),
        };
        let result = catch_up_error_result(wrapped);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorAssetLockInputContested
        );
        assert_eq!(
            result.payment_delivery,
            crate::error::PlatformWalletFFIPaymentDelivery::MaybeSent
        );
    }

    /// The export hands the wallet's report class over beside the result:
    /// the input-cap refusal of a restored lock is held back to the end of
    /// the pass, and a failure with no wallet error behind it (an invalid
    /// handle) is reported last.
    #[test]
    fn should_hand_the_wallets_report_class_over_with_the_catch_up_result() {
        use super::AssetLockCatchUpReportFFI as Report;
        let txid = [7u8; 32];
        let mut report = Report::NotReported;
        let mut invalid =
            unsafe { asset_lock_manager_catch_up_blocking(Handle::MAX, &txid, 0, 1, &mut report) };
        assert_eq!(
            invalid.code,
            PlatformWalletFFIResultCode::ErrorInvalidHandle
        );
        assert_eq!(report, Report::AfterPassLast);
        unsafe { crate::error::platform_wallet_ffi_result_free(&mut invalid) };
    }

    /// A host orders held-back results by the mirror's numeric value, so the
    /// values must keep the wallet's order.
    #[test]
    fn should_keep_the_wallets_report_order_in_the_mirrors_values() {
        use super::{AssetLockCatchUpReport, AssetLockCatchUpReportFFI as Mirror};
        let ranked = [
            AssetLockCatchUpReport::NotReported,
            AssetLockCatchUpReport::AtOnce,
            AssetLockCatchUpReport::AfterPass,
            AssetLockCatchUpReport::AfterPassLast,
        ];
        assert!(ranked.windows(2).all(|pair| pair[0] < pair[1]));
        let values: Vec<u32> = ranked
            .iter()
            .map(|report| Mirror::from(*report) as u32)
            .collect();
        assert!(values.windows(2).all(|pair| pair[0] < pair[1]));
    }

    /// A lock that could not be re-broadcast after a restart must not read
    /// as an ordinary proof wait: the host leaves that one unreported.
    #[test]
    fn should_keep_an_unconfirmed_broadcast_typed_in_the_catch_up_result() {
        use platform_wallet::PlatformWalletError;
        let result = catch_up_error_result(PlatformWalletError::TransactionBroadcastUnconfirmed(
            "no peers".to_string(),
        ));
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed
        );
        assert_eq!(
            result.payment_delivery,
            crate::error::PlatformWalletFFIPaymentDelivery::MaybeSent
        );
    }

    /// The ordinary end of a catch-up, a proof wait that reached its
    /// deadline, keeps the shared code a host may leave unreported, and
    /// still names the lock it holds.
    #[test]
    fn should_fold_a_proof_deadline_into_the_wallet_operation_code() {
        use platform_wallet::PlatformWalletError;
        let out_point = OutPoint::new(Txid::from_byte_array([4u8; 32]), 0);
        let result = catch_up_error_result(PlatformWalletError::FinalityTimeout(out_point));
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
        assert_eq!(
            result.payment_delivery,
            crate::error::PlatformWalletFFIPaymentDelivery::LockHeld
        );
    }

    #[test]
    fn should_keep_the_input_cap_refusal_typed_through_the_exported_catch_up() {
        let (manager, handle) = live_manager_handle();
        let asset_locks = runtime().block_on(async {
            let wallet_id = manager.wallet_ids().await[0];
            let wallet = manager
                .get_wallet(&wallet_id)
                .await
                .expect("the manager just registered this wallet");
            Arc::clone(wallet.asset_locks())
        });
        let transaction = Transaction {
            version: 3,
            lock_time: 0,
            input: (0..101)
                .map(|vout| TxIn {
                    previous_output: OutPoint::new(Txid::from_byte_array([9u8; 32]), vout),
                    ..TxIn::default()
                })
                .collect(),
            output: Vec::new(),
            special_transaction_payload: None,
        };
        let out_point = OutPoint::new(transaction.txid(), 0);
        asset_locks.recover_asset_lock_blocking(
            transaction,
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            out_point,
            None,
        );

        let mut report = super::AssetLockCatchUpReportFFI::NotReported;
        let result = unsafe {
            asset_lock_manager_catch_up_blocking(
                handle,
                &out_point.txid.to_byte_array(),
                out_point.vout,
                1,
                &mut report,
            )
        };
        assert_eq!(
            report,
            super::AssetLockCatchUpReportFFI::AfterPass,
            "the wallet holds the input-cap refusal back to the end of the pass"
        );

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorAssetLockTooManyInputs
        );
        let tracked = asset_locks.list_tracked_locks_blocking();
        assert_eq!(tracked.len(), 1, "the refused row stays tracked");
        assert_eq!(tracked[0].out_point, out_point);
        assert_eq!(tracked[0].status, AssetLockStatus::Broadcast);

        ASSET_LOCK_MANAGER_STORAGE.remove(handle);
    }

    /// Neither exported path may reshape the values a host legitimately
    /// passes: `0` still declines to specify a bound (and draws the recovery
    /// policy's own default downstream), and the 300s the launch catch-up
    /// asks for arrives intact.
    #[test]
    fn the_exported_paths_leave_ordinary_timeouts_alone() {
        let (_manager, handle) = live_manager_handle();

        assert_eq!(resume_extern_with(handle, 0).1, vec![None]);
        assert_eq!(catch_up_extern_with(handle, 0).1, vec![None]);
        assert_eq!(
            resume_extern_with(handle, 300).1,
            vec![Some(Duration::from_secs(300))]
        );
        assert_eq!(
            catch_up_extern_with(handle, 300).1,
            vec![Some(Duration::from_secs(300))]
        );

        ASSET_LOCK_MANAGER_STORAGE.remove(handle);
    }

    /// `timeout_secs` is an unrestricted `u64` on both public resume entry
    /// points. The wait paths it feeds build their deadline as
    /// `Instant::now() + timeout`, which panics once that instant is not
    /// representable — and a panic in an `extern "C"` frame aborts the host
    /// process instead of returning a result code. A caller passing
    /// `UInt64.max` must therefore get a long wait, not a crashed app.
    #[test]
    fn an_extreme_timeout_stays_a_representable_deadline() {
        let timeout = resume_timeout(u64::MAX).expect("a non-zero request is bounded");

        // The arithmetic the resume path performs on this value. Panics —
        // and so aborts the host — on an unrepresentable instant.
        let _deadline = std::time::Instant::now() + timeout;
        assert_eq!(timeout, Duration::from_secs(MAX_TIMEOUT_SECS));
    }

    /// Zero keeps its meaning: it declines to specify a bound and lets the
    /// recovery policy pick its own default. It is NOT a
    /// request for a zero-length wait, which would expire every proof wait
    /// instantly.
    #[test]
    fn zero_declines_to_specify_a_bound() {
        assert_eq!(resume_timeout(0), None);
    }

    /// An ordinary request passes through untouched — the clamp must not
    /// quietly reshape the 300s ceiling the launch catch-up asks for.
    #[test]
    fn an_ordinary_timeout_passes_through_unchanged() {
        assert_eq!(resume_timeout(300), Some(Duration::from_secs(300)));
    }

    #[test]
    fn should_reject_oversized_asset_lock_proof_before_decode() {
        assert!(validate_asset_lock_proof_size(MAX_ASSET_LOCK_PROOF_SIZE_BYTES).is_ok());

        let result = validate_asset_lock_proof_size(MAX_ASSET_LOCK_PROOF_SIZE_BYTES + 1)
            .expect_err("oversized proof must fail");

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
    }
}
