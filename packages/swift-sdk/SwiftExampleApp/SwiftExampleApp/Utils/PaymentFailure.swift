import Foundation
import SwiftDashSDK
import SwiftUI

/// How the app presents a failed payment: the text to show and the one
/// action Rust's class allows. Every payment screen builds its failed state
/// from this, so none of them decides "retry", "resume" or "wait" from an
/// error's case, code or text. Two things no class names are known by the
/// error's case: `unfinishedLocks` and `settlesByItself`.
///
/// The class is the error's `payment` (delivery, `isRetryable`, the held
/// lock), read through `Recovery`. The SDK only carries the class; this
/// mapping is the app's (← Kotlin app `PaymentFailure`):
/// - a retryable `.notSent` offers a retry;
/// - `.lockHeld` resumes the named lock and never funds a new one (an
///   invitation's voucher lock is reclaimed instead, `invitationVoucher`);
/// - everything else waits: a non-retryable `.notSent` (it cannot go
///   through as it is, for the reason its message states), `.maybeSent`
///   (sync settles it) and an unclassified failure (unconfirmed, never
///   retried).
///
/// Whether the failure keeps its slot is `holdsSlot`: only a `.notSent` one
/// releases it. A failure Rust marked as Platform's refusal
/// (`platformRefusal`) says so in its `message`; its class, and so its title,
/// action and hold, stay as they are.
struct PaymentFailure: Equatable {
    /// The one thing a screen may offer after the failure.
    enum Action: Equatable {
        /// Run the operation again (a fresh registration or funding).
        case retry
        /// Resume the tracked asset lock at this outpoint, through the
        /// screen's existing resume flow.
        case resume(AssetLockBuiltOutPoint)
        /// Offer nothing that pays again.
        case wait
    }

    /// What the app may offer a person after a failed payment, read from
    /// Rust's class alone (`delivery`, `isRetryable` and the held lock),
    /// never from the error's case, code or text.
    enum Recovery: Equatable {
        /// Nothing left the wallet and Rust allows running the operation again.
        case retry
        /// Nothing left the wallet, and Rust does not allow running it again
        /// as it is. The reason is the error's own (its message).
        case wait
        /// The payment holds the tracked asset lock at this outpoint: resume
        /// it, never fund a new one.
        case resume(AssetLockBuiltOutPoint)
        /// The payment may have left the wallet: let sync settle it and never
        /// offer a second one.
        case reconcile
        /// No wallet error classified the failure: unconfirmed, never retried.
        case unconfirmed

        init(_ payment: PlatformPaymentClass?) {
            guard let payment else {
                self = .unconfirmed
                return
            }
            switch payment.delivery {
            case .notSent: self = payment.isRetryable ? .retry : .wait
            case .maybeSent: self = .reconcile
            case .lockHeld(let outPoint): self = .resume(outPoint)
            }
        }

        /// What happened to the payment and the one action the class allows.
        var suggestion: String {
            switch self {
            case .retry:
                return "Nothing was sent. You can try again."
            case .wait:
                return "Nothing was sent. This request cannot go through as it is."
            case .resume:
                return "The funds are held in an asset lock. Resume that lock to finish; do not start a new payment."
            case .reconcile:
                return "The payment may have gone through. Wait for the wallet to sync before doing anything else; "
                    + "do not send it again."
            case .unconfirmed:
                return "Submission result is unconfirmed. Check history and reconcile the original operation "
                    + "before submitting again."
            }
        }

        /// `suggestion` for a failed invitation create, whose held lock is
        /// the invitation's voucher: the generic resume refuses a voucher
        /// lock, and its funds come back through the voucher's reclaim.
        var invitationVoucherSuggestion: String {
            switch self {
            case .resume:
                return "The funds are held in the invitation's voucher lock. Reclaim the voucher from Sent "
                    + "invitations to get them back; do not create a new invitation."
            case .retry, .wait, .reconcile, .unconfirmed:
                return suggestion
            }
        }
    }

    let recovery: Recovery
    /// The error's wording (`PlatformRefusalText.detail(for:)`: plain words
    /// for a typed refusal, else its own description, then the consensus code
    /// when there is one), shown after the class's text.
    let detail: String
    /// Whether the operation that failed created an invitation, so a held
    /// lock is the invitation's voucher: its funds come back through the
    /// voucher's reclaim, not the generic resume (which refuses a voucher).
    /// Known from the operation, never from the error.
    let invitationVoucher: Bool
    /// Whether Rust marked the failure as Platform's refusal
    /// (`PlatformPaymentClass.isPlatformRefusal`): `message` then says
    /// "Platform refused this" instead of "may have gone through". Read from
    /// the class, never derived; nothing else here reads it.
    let platformRefusal: Bool
    /// The unfinished asset locks (`<txid>:<vout>`) beside which Rust refused
    /// the payment (`PlatformWalletError.unfinishedAssetLocks`), else empty.
    /// Read from the error's case: the class cannot say it, and the way on is
    /// a warning (`UnfinishedLockWarningView`), not the class's action. The
    /// class still decides whether the failure holds its slot.
    let unfinishedLocks: [String]
    /// Whether the payment was refused because a pending operation already
    /// spends its held lock (`PlatformWalletError.pendingOperationInProgress`).
    /// Read from the error's case, for the text alone: the wallet looks for
    /// that operation's outcome itself, so a resume is refused until it has.
    let settlesByItself: Bool

    init(_ error: Error, invitationVoucher: Bool = false) {
        var unfinishedLocks: [String] = []
        if case PlatformWalletError.unfinishedAssetLocks(let outPoints, _) = error {
            unfinishedLocks = outPoints
        }
        let settlesByItself: Bool
        switch error {
        case PlatformWalletError.pendingOperationInProgress: settlesByItself = true
        case let drain as WalletDrainAttemptError: settlesByItself = drain.settlesByItself
        default: settlesByItself = false
        }
        self.init(
            payment: Self.paymentClass(of: error),
            detail: PlatformRefusalText.detail(for: error),
            invitationVoucher: invitationVoucher,
            unfinishedLocks: unfinishedLocks,
            settlesByItself: settlesByItself
        )
    }

    init(
        payment: PlatformPaymentClass?,
        detail: String,
        invitationVoucher: Bool = false,
        unfinishedLocks: [String] = [],
        settlesByItself: Bool = false
    ) {
        self.recovery = Recovery(payment)
        self.detail = detail
        self.invitationVoucher = invitationVoucher
        self.unfinishedLocks = unfinishedLocks
        self.settlesByItself = settlesByItself
        self.platformRefusal = payment?.isPlatformRefusal ?? false
    }

    /// The failure a payment screen's `error` stands for, or `nil` when no
    /// payment was attempted, which the screen shows as its own message
    /// (← Kotlin `PaymentFailure.ofPayment`): only the screen's own input
    /// check (not an SDK error). Every SDK error comes from a call that may
    /// have started the payment, so it is a failure; a wallet error with no
    /// class (the FFI's `Unknown` delivery decodes to none, and a paid call
    /// can come back that way) is unconfirmed and holds its slot, never a
    /// refusal before any payment.
    static func ofPayment(_ error: Error, invitationVoucher: Bool = false) -> PaymentFailure? {
        switch error {
        case is PlatformWalletError, is ShieldedIdentityCreateUnconfirmedError, is SDKError:
            return PaymentFailure(error, invitationVoucher: invitationVoucher)
        default:
            return nil
        }
    }

    /// The failure a payment screen keeps after `error`: `error`'s own
    /// (`ofPayment`), or `previous` when `error` is not an SDK error. Such an
    /// error says nothing about the payment, so it never clears a hold an
    /// earlier failure put on the screen (← Kotlin `PaymentFailure.keptAfter`).
    static func keptAfter(
        _ previous: PaymentFailure?,
        error: Error,
        invitationVoucher: Bool = false
    ) -> PaymentFailure? {
        ofPayment(error, invitationVoucher: invitationVoucher) ?? previous
    }

    /// Whether a screen whose last payment ended in `failure` (`nil`: none,
    /// or it succeeded) may start a fresh payment. Every payment screen's
    /// submit control and its action both read this: `false` while the
    /// failure holds its slot (`holdsSlot`), until a success, a later
    /// `.notSent` result or the user's confirmed release clears it.
    static func permitsFreshPayment(after failure: PaymentFailure?) -> Bool {
        failure?.permitsRestart(resuming: nil) ?? true
    }

    /// Rust's class of the error, `nil` when it carries none.
    static func paymentClass(of error: Error) -> PlatformPaymentClass? {
        switch error {
        case let wallet as PlatformWalletError: return wallet.payment
        case let unconfirmed as ShieldedIdentityCreateUnconfirmedError: return unconfirmed.payment
        case let drain as WalletDrainAttemptError: return drain.payment
        default: return nil
        }
    }

    var action: Action {
        switch recovery {
        case .retry: return .retry
        case .resume(let outPoint): return .resume(outPoint)
        case .wait, .reconcile, .unconfirmed: return .wait
        }
    }

    /// The lock to resume, `nil` unless the action is `.resume`.
    var heldLock: AssetLockBuiltOutPoint? {
        if case .resume(let outPoint) = action { return outPoint }
        return nil
    }

    /// A short heading for the failed state.
    var title: String {
        guard unfinishedLocks.isEmpty else { return "Not sent" }
        switch recovery {
        case .retry: return "Failed"
        case .wait: return "Not sent"
        case .resume:
            return invitationVoucher ? "Funds held in the invitation voucher" : "Funds held in an asset lock"
        case .reconcile: return "May have gone through"
        case .unconfirmed: return "Not confirmed"
        }
    }

    /// What a payment refused for a pending operation that already spends its
    /// held lock says, in place of the class's "Resume that lock to finish".
    static let settlesByItselfNote =
        "The funds are held in an asset lock, and an operation that spends it was already sent. "
        + "The wallet finds its outcome by itself and lists it under Pending Operations; do not "
        + "start a new payment. If the lock is still listed once that operation is settled, resume it."

    /// The class's text (or `PlatformRefusalText.platformRefusalNote` for a
    /// failure marked as Platform's refusal), the held lock when there is
    /// one, then the detail. Beside unfinished locks the detail alone, which
    /// says that nothing was sent and names them.
    var message: String {
        guard unfinishedLocks.isEmpty else { return detail }
        if let heldLock, invitationVoucher {
            return "\(recovery.invitationVoucherSuggestion) Voucher lock \(heldLock.outPointHex) is "
                + "listed under Sent invitations. \(detail)"
        }
        if let heldLock, settlesByItself {
            return "\(Self.settlesByItselfNote) Asset lock \(heldLock.outPointHex). \(detail)"
        }
        if let heldLock {
            return "\(recovery.suggestion) Asset lock \(heldLock.outPointHex) is listed with the "
                + "wallet's resumable asset locks. \(detail)"
        }
        let suggestion = platformRefusal ? PlatformRefusalText.platformRefusalNote : recovery.suggestion
        return "\(suggestion) \(detail)"
    }

    /// Whether the failure holds its slot (the screen's form, the
    /// coordinator's controller, its Dismiss) until it is resumed or the
    /// user leaves the flow. Every gate on a failed payment reads this.
    ///
    /// A failure that may have left the wallet (`.maybeSent`), holds an
    /// asset lock (`.lockHeld`) or carries no class holds it: a new request
    /// could pay a second time. Any `.notSent` failure, retryable or not,
    /// releases it: nothing left the wallet, so Dismiss and a corrected new
    /// request are allowed (Rust refuses again if something still blocks).
    var holdsSlot: Bool {
        switch recovery {
        case .retry, .wait: return false
        case .resume, .reconcile, .unconfirmed: return true
        }
    }

    /// Whether a failed attempt may be started again by an operation that
    /// resumes `resuming` (`nil` for a fresh one): any operation after a
    /// failure that releases its slot (`holdsSlot`), only the resume of the
    /// held lock after a held one, nothing after any other.
    func permitsRestart(resuming: AssetLockBuiltOutPoint?) -> Bool {
        guard holdsSlot else { return true }
        return heldLock.map { resuming == $0 } ?? false
    }

    /// Whether the failure may have left the wallet with no lock to resume
    /// (`holdsSlot` without `heldLock`), so the user releases its slot once
    /// they confirmed the original payment in the history. Never released
    /// automatically: only the history shows whether the payment went through.
    var releasableAfterReconciliation: Bool { holdsSlot && heldLock == nil }

    /// A failed progress screen's footer: `dismissText` only where Dismiss is
    /// offered (a failure that releases its slot), else the action that is.
    func progressFooter(dismissText: String) -> String {
        guard holdsSlot else { return dismissText }
        guard heldLock != nil else {
            return "Check the payment in the history before releasing this entry."
        }
        return settlesByItself
            ? "The wallet finds the outcome of this payment by itself."
            : "Resume the held asset lock to finish this payment."
    }
}

extension PaymentFailure {
    /// Whether a screen whose paid submission threw `error` must not offer
    /// it again: an SDK error whose failure holds its slot (`holdsSlot`:
    /// `.maybeSent`, `.lockHeld`, or no class, which is how a paid call's
    /// result Rust could not hand back arrives). Read from Rust's class
    /// alone, never from the error's case. An error that is not an SDK error
    /// (the screen's own input check) never holds.
    static func holdsSubmission(after error: Error) -> Bool {
        ofPayment(error)?.holdsSlot ?? false
    }
}

/// The icon a list gives an attempt that ended without success. "Failed" is
/// kept for one that sent nothing: an attempt that may have gone through, or
/// whose funds are held in a lock, still needs the user's attention, but the
/// icon must not tell them that it was not paid.
enum FailureMark: Equatable {
    case failed
    case unsettled

    var icon: String {
        switch self {
        case .failed: return "xmark.octagon.fill"
        case .unsettled: return "exclamationmark.triangle.fill"
        }
    }

    var tint: Color {
        switch self {
        case .failed: return .red
        case .unsettled: return .orange
        }
    }
}

extension PaymentFailure {
    var mark: FailureMark { holdsSlot ? .unsettled : .failed }
}

extension AssetLockBuiltOutPoint {
    /// The outpoint a resume call takes (`txid` in wire order), for naming
    /// the lock a restart resumes. `nil` for a txid that is not 32 bytes.
    static func resuming(txid: Data, vout: UInt32) -> AssetLockBuiltOutPoint? {
        AssetLockBuiltOutPoint(rawBytes: txid + withUnsafeBytes(of: vout.littleEndian) { Data($0) })
    }
}
