//! The evidence of a wallet write's waits, for the `*_with_wait_result` form of each write.
//!
//! A wallet write that waits for its result has two exported forms with the same arguments and
//! the same result: `platform_wallet_x` and `platform_wallet_x_with_wait_result`, which takes
//! one more argument, `wait_result_json_out`. Both call one inner function; the plain form
//! discards the evidence. On success the second form writes one JSON object to
//! `wait_result_json_out`, freed with `platform_wallet_string_free`; on failure it leaves it
//! null. A null `wait_result_json_out` gives the plain form's behaviour.
//!
//! A wallet write that succeeded always has evidence: each of its steps is there, with what
//! its wait established or with the reason it has none. So every path of an inner function
//! that ends in success calls [`keep`] first, and the pointer is set. A host still reads
//! success from the result, never from the pointer: a form that kept nothing has a bug, and
//! `rs_sdk_ffi::wait_result::with_wait_result` then returns its result as it is, with the
//! pointer null, and logs an error. It neither panics nor reports a failure, because the write
//! has happened.
//!
//! The object lists the state transitions the write is made of, in the order they were sent
//! (`platform_wallet::WriteEvidence`):
//!
//! ```json
//! {"steps": [
//!   {"step": "identity_create",
//!    "wait_result": {"guarantee": {"type": "affected_state", "tag": 1}, "execution_proved": true,
//!                    "owner_balance": 1000, "metadata": {"height": 42},
//!                    "receipt": {"block_height": 42, "code": 0, "gas_used": 123},
//!                    "state_before_block": {"type": "not_in_response", "tag": 0}},
//!    "absent": null}
//! ]}
//! ```
//!
//! `step` names the transition (`platform_wallet::WriteStep::name`); a step is written by its
//! name alone. `wait_result` is what this
//! call's wait for it established, in the shape `rs_sdk_ffi::wait_result_to_json` writes for
//! every write of the SDK's own C interface (see `rs_sdk_ffi::wait_result`; the `metadata`
//! above is shortened), so a host reads it with the parser it already has. Where the step
//! succeeded and this call holds no result of a wait for it, `wait_result` is null and `absent`
//! says why, with the name and the tag the reason itself gives
//! (`platform_wallet::AbsentWait::name` and `tag`):
//!
//! - `{"type": "earlier_result_adopted", "tag": 0}`: an earlier call sent the transition; this
//!   one found its result with a proved read, sent nothing and waited for nothing.
//! - `{"type": "proved_by_later_read", "tag": 1}`: this call sent the transition and its wait
//!   returned no verified result; a proved read made afterwards pins this call's own
//!   transition: a proved block holds exactly the bytes it sent, with result code 0.
//! - `{"type": "effect_proved_by_later_read", "tag": 2}`: this call sent the transition and
//!   its wait returned no verified result; proved reads made afterwards show the state the
//!   transition writes, and cannot tell this call's transition from another that writes the
//!   same state (another device with the same seed, or an earlier attempt). The effect is
//!   proved; which transition caused it is not.
//!
//! A write picks between the last two by what its read shows, not by which write it is. A
//! host that does not know a reason keeps its name and its tag and reads it as another reason.
//!
//! A write of several transitions lists them all. A DPNS name registration lists
//! `dpns_preorder`, then `dpns_domain`, and `dpns_expiring_preorder_delete` before them when a
//! pending preorder about to expire was deleted first. Its `dpns_preorder` step carries
//! `earlier_result_adopted` when a pending preorder an earlier registration left was revealed
//! again.
//!
//! A call can succeed and hold no result of a write: an erase that was not submitted
//! (`platform_wallet_document_erase_and_observe`), an app transition whose outcome is not
//! `CONFIRMED` (`platform_wallet_submit_app_transition`), or a refund of an external address
//! funding that an earlier call of the session sent and proved, and whose record alone was
//! left to store (`platform_address_wallet_refund_unpayable_external_funding_signer`). Its
//! evidence is `{"steps": []}`: nothing was sent, or the transition is not known to have
//! executed. The value says which for the first two; the refund returns an empty changeset
//! either way, and the empty steps are what tells that this call sent nothing.
//!
//! An identity create paid from the shielded pool
//! (`platform_wallet_manager_shielded_identity_create_from_pool`) whose wait returned no
//! result carries `effect_proved_by_later_read` on its one step when proved reads then found
//! an identity at the id the create derives, holding every submitted key. The reads show that
//! such an identity exists; they do not show which transition created it.
//!
//! A token pool write (a purchase, a transfer, an unshield, a shield, a mint or a burn of a
//! token's shielded pool) carries the wait of its one transition as it came. The proof in that
//! wait shows the state the transition affects, which alone does not prove that this
//! transition executed; a verified receipt of its success, when the node sent one, does
//! (`execution_proved`). That is separate from what the wallet does with the write: it
//! succeeds as submitted and stays pending until a shielded sync confirms it, either way.
//!
//! A shield from an asset lock, a wallet drain or a CoinJoin drain included, is one
//! `shield_from_asset_lock` step. It can succeed with no wait of this call, and the step then
//! carries the reason:
//!
//! - `earlier_result_adopted`: this call sent nothing. A shield the wallet sent before with this
//!   lock is proved executed, or Platform proved the lock of a wallet drain consumed. Only a call
//!   that resumes a lock, or a drain, ends so.
//! - `proved_by_later_read`: this call sent the transition, its wait returned no verified
//!   result, and a proved block holds the transition: it executed.
//! - `effect_proved_by_later_read`: this call sent the transition, and only its effect is
//!   proved: the nullifiers of the shield are recorded, or the block holds an attempt that an
//!   earlier call may have sent. For a wallet drain it can also be that its lock is proved
//!   consumed, which does not say what consumed it.
//!
//! The writes the wallet sends as a pending operation (an identity's credit transfers to an
//! identity and to Platform addresses, its withdrawal and its shield, a transfer, a withdrawal
//! and a shield from Platform addresses, a registration and a shield paid by an asset lock)
//! name the reason by what their record keeps of the landing: `proved_by_later_read` where a
//! proved block holds the write's own transition, and `effect_proved_by_later_read` where only
//! its effect was recognised in proved state. The two credit transfers, and a transfer and a
//! withdrawal from Platform addresses, are shown executed by their block alone, so they carry
//! only the first. A shield, whatever pays for it, is also recognised by the nullifiers of its
//! bundle, a withdrawal by its withdrawal document and a registration by the identity at its
//! lock's id, so these can carry either.
//!
//! A seed pool run (`platform_wallet_manager_shielded_seed_pool_notes`) sends one transition
//! per batch: its evidence has one `shield_from_asset_lock` step per batch, in the order they
//! were sent. Steps of one name are read from the list, not looked up by name.
//!
//! So can a DashPay write. A contact request the wallet tracked as sent already
//! (`platform_wallet_send_contact_request_with_signer`, with the outcome that says so), an
//! accept whose reply it tracked already (`platform_wallet_accept_contact_request_with_signer`)
//! and a contact info save that stored the edit and published nothing
//! (`platform_wallet_set_dashpay_contact_info_with_signer`) hand out `{"steps": []}` too. For
//! the first two the empty steps say that this call holds no result of a wait, and no more:
//! never that nothing was sent, and not that any call waited for the request, which the wallet
//! may track from a proved read alone. A contact request this call itself found on Platform
//! with a proved read names its step, `dashpay_contact_request`, with `earlier_result_adopted`,
//! and only where the request it returns is the one that read found.
//!
//! A DashPay write paid from the shielded pool that paid for nothing, because its request or
//! its reply was sent before (a private contact request, a request through a key exchange, and
//! the accepts of either), is told the same way. Where a proved read of this call returned the
//! very request it hands out, a public one, the step is `dashpay_contact_request` with
//! `earlier_result_adopted`; where the wallet only tracked it, the evidence is `{"steps": []}`.
//!
//! Nothing is read from the network to fill the evidence in: it is what the wait returned.
//!
//! # A panic
//!
//! Both forms of a write report a panic in it the same way: as a result, where panics unwind,
//! and never as an unwind into the caller's C frame, which would end the host's process. The
//! result says the write may have been sent, because a panic can come after the broadcast,
//! and `wait_result_json_out` is null, as on every failure. An iOS build aborts on a panic
//! (`panic = "abort"`), so no guard has an effect there.
//!
//! Every pair runs its inner function through [`guarded_write`], with the report its family
//! gives ([`WritePanic`]): [`WRITE_PANIC_GUIDANCE`], or a text of its own where there is more
//! to say. Those are:
//!
//! - a credit transfer to an identity or to Platform addresses and a credit withdrawal, which are
//!   pending operations;
//! - a top-up of an identity from Platform addresses;
//! - a registration paid from Platform addresses;
//! - the submission of an app transition;
//! - a claim of contract fees, the writes of fee shares, and a purchase of them;
//! - a moderation write;
//! - a transfer between Platform addresses and a withdrawal from them;
//! - a funding of Platform addresses from an asset lock, its resumes and its refund
//!   ([`WritePanic::funding`]);
//! - a shielded write that spends the notes of the credit pool or of a token's pool, or
//!   shields into one: the code of a spend whose outcome is not known and the guidance its own
//!   guard gave (`shielded_send::spend_panic`, `SPEND_PANIC_GUIDANCE`);
//! - a shield from an asset lock, the seed pool and the wallet drain, which hold an asset
//!   lock ([`WritePanic::funding`]). The wallet drain keeps a guard of its own inside its
//!   body as well, with the same report, so that its outcome is written after a caught panic;
//! - a DashPay profile write, which also keeps the code its own guard gave;
//! - a claim of an invitation;
//! - a DashPay write paid from the shielded pool (a private contact request, a request through
//!   a key exchange, their accepts, a key exchange and a private document entry), which reports
//!   as the shielded writes do. An accept that replies in kind does so too where the build has
//!   shielded support, and as the public accept where it has none.
//!
//! The panic is named for the plain form, or, for a Platform address write, a shielded one, a
//! DashPay profile write and a DashPay write paid from the shielded pool, for the operation it
//! has always reported under. A constant holds the name for those and for every DashPay write.
//!
//! Six pairs keep a guard of their own instead, in the files that export them: the writes
//! paid by an asset lock (a registration, a top-up and their resumes, in
//! `identity_registration_funded_with_signer` and `identity_top_up`). Their guard names the
//! operation and the lock's resume, and the top-up of another identity writes the outpoint of
//! the lock it built once the guard has returned.
//!
//! The test in `wait_result::tests::guard` reads the sources and holds every exported pair to
//! this: it names the six, and fails for any other pair that is not on the helper.

use crate::error::{
    catch_panic_to_code, PlatformWalletFFIResult, PlatformWalletFFIResultCode,
    FUNDING_PANIC_GUIDANCE,
};
use platform_wallet::{
    panicked_payment_class, PaymentDelivery, StepEvidence, StepWait, WriteEvidence, Written,
};
use rs_sdk_ffi::wait_result::{with_wait_result, WaitEvidence, WriteOutcome};
use rs_sdk_ffi::wait_result_to_json;
use serde_json::{json, Value};
use std::os::raw::c_char;

impl WriteOutcome for PlatformWalletFFIResult {
    fn succeeded(&self) -> bool {
        self.code == PlatformWalletFFIResultCode::Success
    }
}

/// What a host should know after a write panicked, where its family has nothing more exact to
/// say.
pub(crate) const WRITE_PANIC_GUIDANCE: &str = "The write may or may not have been broadcast. Do \
     not send it again before reconciling: read the state it changes first.";

/// How a panic in a write is reported to the host ([`guarded_write`]).
pub(crate) struct WritePanic {
    /// The result code. It must not promise that nothing was sent.
    pub(crate) code: PlatformWalletFFIResultCode,
    /// Whether the write may have left the wallet, and whether a retry is allowed.
    pub(crate) payment: (PaymentDelivery, bool),
    /// What the host does next, appended to the message.
    pub(crate) guidance: &'static str,
}

impl WritePanic {
    /// The report of a write whose state transition may have been broadcast before the panic:
    /// `ErrorTransactionBroadcastUnconfirmed`, maybe sent and never retried, the class the
    /// wallet gives a call that panicked ([`panicked_payment_class`]).
    ///
    /// A write that holds an asset lock needs more than this says: [`Self::funding`].
    pub(crate) fn maybe_sent(guidance: &'static str) -> Self {
        Self {
            code: PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed,
            payment: panicked_payment_class(),
            guidance,
        }
    }

    /// The report of a write that builds, resumes or consumes an asset lock, which
    /// [`catch_funding_panic`](crate::error::catch_funding_panic) takes from here: the lock
    /// may have been broadcast, and the guidance names its resume.
    pub(crate) fn funding() -> Self {
        Self::maybe_sent(FUNDING_PANIC_GUIDANCE)
    }
}

/// The body of both exported forms of a wallet write (the module's documentation names the
/// six pairs that keep a guard of their own). `call` is the inner function the two forms
/// share; the plain form passes a null `out`, the `_with_wait_result` form its
/// `wait_result_json_out`. On
/// success with a non-null `out` the evidence `call` kept is written there
/// ([`with_wait_result`]).
///
/// `block_on_worker` re-raises a worker's panic on the calling thread, which is inside the
/// export's `extern "C"` frame. Here it is caught first ([`catch_panic_to_code`], which says
/// where that works and where a panic still aborts): the host gets `panic`'s result, named
/// for `operation`, and `out` stays null. [`with_wait_result`] sets `out` to null before
/// `call` runs and writes it only once `call` has returned, so an unwind leaves no string
/// behind and nothing to free.
///
/// # Safety
/// `out` is null or points to a writable `*mut c_char`.
pub(crate) unsafe fn guarded_write(
    operation: &str,
    panic: WritePanic,
    out: *mut *mut c_char,
    call: impl FnOnce(&mut WaitEvidence) -> PlatformWalletFFIResult,
) -> PlatformWalletFFIResult {
    catch_panic_to_code(
        operation,
        panic.code,
        Some(panic.payment),
        panic.guidance,
        || unsafe { with_wait_result(out, call) },
    )
}

/// Keeps the evidence of a wallet write where it is wanted and returns the write's value.
pub(crate) fn keep<T>(out: &mut WaitEvidence, written: Written<T>) -> T {
    out.keep_json(|| write_evidence_to_json(&written.evidence));
    written.value
}

/// The evidence of a wallet write, as JSON: its steps in the order they were sent.
pub(crate) fn write_evidence_to_json(evidence: &WriteEvidence) -> Value {
    json!({
        "steps": evidence.steps().iter().map(step_to_json).collect::<Vec<_>>(),
    })
}

fn step_to_json(evidence: &StepEvidence) -> Value {
    let (wait_result, absent) = match &evidence.wait {
        StepWait::Waited(wait) => (wait_result_to_json(wait), Value::Null),
        StepWait::Absent(reason) => (
            Value::Null,
            json!({"type": reason.name(), "tag": reason.tag()}),
        ),
    };
    json!({
        "step": evidence.step.name(),
        "wait_result": wait_result,
        "absent": absent,
    })
}

#[cfg(test)]
mod tests;
