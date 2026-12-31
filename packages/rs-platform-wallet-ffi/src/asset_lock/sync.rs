//! FFI bindings for asset lock sync/resume operations.

use crate::error::*;
use crate::handle::*;
use crate::runtime::{run_on_big_stack_thread, runtime};
use crate::{check_ptr, unwrap_option_or_return, unwrap_result_or_return};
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
/// It stands **in the argument position** of the `resume_asset_lock` call
/// below rather than beside it, and that placement is the whole point: a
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
/// recipient (`has_identity_recipient` / `has_shielded_recipient` /
/// `has_platform_address_recipients` on the tracked-lock lists) must be
/// consumed only for that recipient: the record is wallet policy, not
/// something the signature enforces, and whoever holds the key can sign the
/// lock to anyone. To top up an identity from a tracked lock, use
/// [`crate::platform_wallet_resume_identity_top_up_to_recorded_recipient_signer`],
/// which pays the identity the lock records and no other; to finish an
/// external Platform-address funding,
/// [`crate::platform_address_wallet_resume_fund_from_asset_lock_to_recorded_recipients_signer`].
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
/// record cannot prove it — so an unbounded wait is a
/// `Notify` loop with no terminating event, which pins the calling
/// host thread permanently rather than merely delaying an answer: the
/// caller blocks until the big-stack thread polling the resume below
/// returns.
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
        // Big-stack polling, NOT bare `runtime().block_on`: hosts call this
        // from dispatch/concurrency threads with ~512 KB of stack, and an
        // unoptimized build of the `resume_asset_lock` poll chain needs
        // ~600 KB (a release build ~120 KB), a SIGBUS in the stack guard.
        // Same remedy as the Sync Now entry points. `run_on_big_stack_thread`
        // rather than `block_on_worker` because the future borrows `manager`
        // and `out_point`, so it is not `'static`.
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

#[cfg(test)]
mod tests {
    use super::{
        asset_lock_manager_resume, resume_timeout, timeout_probe, validate_asset_lock_proof_size,
        MAX_ASSET_LOCK_PROOF_SIZE_BYTES, MAX_TIMEOUT_SECS,
    };
    use crate::error::PlatformWalletFFIResultCode;
    use crate::handle::{Handle, ASSET_LOCK_MANAGER_STORAGE};
    use crate::runtime::runtime;
    use platform_wallet::test_support::{test_platform_wallet_manager, NoopTestPersister};
    use platform_wallet::PlatformWalletManager;
    use std::os::raw::c_char;
    use std::sync::Arc;
    use std::time::Duration;

    /// The clamp the exported path must apply.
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

    /// The clamp has to hold on the ABI itself, not just in the helper.
    ///
    /// `asset_lock_manager_resume` is the symbol a host can actually reach,
    /// and the conversion helper is private: an entry point that stops
    /// routing `timeout_secs` through it — or that grows a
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

    /// The exported path may not reshape the values a host legitimately
    /// passes: `0` still declines to specify a bound (and draws the recovery
    /// policy's own default downstream), and an ordinary one arrives intact.
    #[test]
    fn the_exported_resume_leaves_ordinary_timeouts_alone() {
        let (_manager, handle) = live_manager_handle();

        assert_eq!(resume_extern_with(handle, 0).1, vec![None]);
        assert_eq!(
            resume_extern_with(handle, 300).1,
            vec![Some(Duration::from_secs(300))]
        );

        ASSET_LOCK_MANAGER_STORAGE.remove(handle);
    }

    /// `timeout_secs` is an unrestricted `u64` on the public resume entry
    /// point. The wait paths it feeds build their deadline as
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

    /// An ordinary request passes through untouched.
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
