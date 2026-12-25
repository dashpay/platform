import Foundation
import SwiftDashSDK

/// Per-slot state owned by a single platform-address funding attempt.
///
/// Mirrors [`IdentityRegistrationController`] for the
/// `AddressFundingFromAssetLockTransition` flow. One controller is
/// created per slot (`AddressFundFromAssetLockCoordinator.SlotKey`)
/// when the user submits `FundFromAssetLockPlatformAddressView`. The
/// controller owns the in-flight `Task`, exposes its current `phase`
/// via `@Published`, and survives view dismissal via
/// `AddressFundFromAssetLockCoordinator` on `PlatformWalletManager`.
///
/// The 4-step progress in `AddressFundFromAssetLockProgressView` derives its
/// step from a combination of `phase` (Step 1, Step 4) and the live
/// `PersistentAssetLock` row queried via `@Query` filtered by
/// `walletId` + the asset-lock funding-type discriminant (Step 2/3,
/// driven by `statusRaw`).
///
/// Address-funded asset locks differ from identity-registration asset
/// locks in one important way: there's no per-identity-index slot. A
/// wallet can fund many addresses from the same funding-type family,
/// so the slot here keys on the recipient address hash rather than a
/// numeric index. The Rust-side asset-lock builder still pulls fresh
/// credit-output keys from the `AssetLockAddressTopUp` BIP44 family;
/// the index advances naturally per call.
@MainActor
final class AddressFundFromAssetLockController: ObservableObject {
    /// Who the funding pays.
    enum Destination: Hashable {
        /// One of this wallet's own Platform addresses: a top-up.
        ///
        /// `hash` is 20 bytes for a P2PKH address and 32 for a P2PQKH one;
        /// `type` is the address's storage type byte (0 = P2PKH,
        /// 2 = P2PQKH). The post-success back-fill records both on the
        /// lock's row, and the type drives the bech32m text shown for it.
        case ownAddress(platformAccountIndex: UInt32, hash: Data, type: UInt8)
        /// The payees this lock recorded when it was built to pay someone
        /// else. Rust reads them from the lock; nothing is picked here.
        case recordedPayees(of: AssetLockBuiltOutPoint)
    }

    enum Phase: Equatable {
        /// Pre-submit. The controller exists but `submit` hasn't
        /// fired yet. Not surfaced by the progress view (the view
        /// only opens after a submit).
        case idle
        /// Steps 1-3 inclusive: the FFI funding call is in flight.
        /// Stage within this phase is read from the matching
        /// `PersistentAssetLock.statusRaw` row.
        case inFlight
        /// Step 4: the funding is done. `newBalance` is the credited own
        /// address's proof-attested balance, `nil` when it is not known and
        /// for a payment to recorded payees, which reports none.
        case completed(newBalance: UInt64?)
        /// Failure terminal state, presented by `PaymentFailure` from
        /// Rust's payment class. Its message is shown inline in
        /// `AddressFundFromAssetLockProgressView`'s step 4, and its action
        /// says what may run again (a retry, or only the resume of the held
        /// lock). The row stays in the coordinator's map until the user
        /// dismisses it manually.
        case failed(PaymentFailure)

        /// Whether the controller is currently holding its slot.
        /// Used by the Resumable Funding surface to hide orphan
        /// asset locks whose slot is mid-flight — otherwise the
        /// same lock could appear in both Pending and Resumable
        /// lists during the broadcast-to-success window, letting
        /// the user race a duplicate Resume tap against the
        /// original FFI call.
        /// What may run on a `.failed` slot again is decided by
        /// `permitsSubmit` from the failure's payment class.
        var isActive: Bool {
            switch self {
            case .inFlight:
                return true
            case .idle, .completed, .failed:
                return false
            }
        }

        /// Whether an operation resuming `resuming` (`nil` for a fresh
        /// funding) may start from this phase: from `.idle`, and from
        /// `.failed` only as its class allows.
        func permitsSubmit(resuming: AssetLockBuiltOutPoint?) -> Bool {
            switch self {
            case .idle: return true
            case .failed(let failure): return failure.permitsRestart(resuming: resuming)
            case .inFlight, .completed: return false
            }
        }
    }

    /// Current phase. Updates flow:
    /// `.idle` → `.inFlight` (submit) →
    /// `.completed(balance) | .failed(message)`.
    @Published private(set) var phase: Phase = .idle

    /// Wallet this controller is bound to. Stored so the coordinator
    /// and the progress view can filter `PersistentAssetLock` rows
    /// by `(walletId, fundingTypeRaw == AssetLockAddressTopUp)`.
    let walletId: Data

    /// Who the funding pays: the slot it holds, and how every screen names it.
    let destination: Destination

    /// The lock the last `submit` resumed, `nil` for a fresh funding, whose
    /// lock is not known until it is built.
    private(set) var resumedLock: AssetLockBuiltOutPoint?

    /// Timestamp of the most recent `submit` call. Used by the
    /// coordinator's TTL-based retention policy (`.completed` rows
    /// purge ~30s after the success transition).
    private(set) var lastSubmittedAt: Date?

    /// Active funding task. Holds a reference so the coordinator's
    /// stash retains the work until completion; cancellation isn't
    /// wired today (the FFI call doesn't yet support clean abort).
    private var task: Task<Void, Never>?

    /// Outpoints of `Consumed` address-funding locks observed on
    /// this wallet **before** `submit()` fired. Captured by the
    /// caller (`FundFromAssetLockPlatformAddressView.submit`) immediately before
    /// kicking off the FFI body and recorded by the `submit()` that starts it
    /// (a caller that only binds to a running or completed funding leaves it
    /// alone) so the post-success
    /// back-fill can compute the delta against the new set and
    /// deterministically match this funding's consumed lock — even
    /// when two concurrent fundings on the same wallet land in close
    /// succession.
    ///
    /// `nil` (default) means snapshot wasn't captured; the back-fill
    /// falls back to its earlier "newest unrecipiented" heuristic.
    var preSubmitConsumedOutpoints: Set<String>?

    /// The lock whose row the back-fill stamped with the credited address,
    /// `nil` until then.
    var stampedOutPoint: String?

    /// Which of `consumed` (outpoints of Consumed rows without a recipient,
    /// newest first) this funding consumed: the lock it resumed, else the one
    /// that was not Consumed before it was submitted. `nil` when none or more
    /// than one could be it.
    ///
    /// The back-fill runs each time a view shows the completed funding. Once
    /// it stamped a lock, no other lock is this funding's: the only one left
    /// without a recipient would belong to another funding.
    func consumedOutPoint(among consumed: [String]) -> String? {
        if let known = stampedOutPoint ?? resumedLock?.outPointHex {
            return consumed.contains(known) ? known : nil
        }
        guard let before = preSubmitConsumedOutpoints else { return consumed.first }
        let new = consumed.filter { !before.contains($0) }
        return new.count == 1 ? new[0] : nil
    }

    init(
        walletId: Data,
        destination: Destination
    ) {
        self.walletId = walletId
        self.destination = destination
    }

    /// Whether the funding is a payment to someone else, never to be shown as
    /// a top-up of this wallet's own address.
    var paysSomeoneElse: Bool {
        if case .recordedPayees = destination { return true }
        return false
    }

    /// Submit the funding. Defensively rejects any phase that
    /// shouldn't fire a fresh FFI call:
    ///   - `.inFlight`: a second FFI call would race the first.
    ///   - `.completed`: re-submitting after success would flip the
    ///     UI from "Done" back to a spinner before failing on the
    ///     consumed lock.
    ///   - `.failed` whose class does not allow this operation
    ///     (`Phase.permitsSubmit`): a fresh funding only after a
    ///     failure that released the slot (any `.notSent`), a resume
    ///     only of the lock a held failure names.
    ///
    /// `resuming` names the lock `body` resumes, `nil` for a fresh
    /// funding. `preSubmitConsumedOutpoints` is stored with the attempt it
    /// starts. `body` performs the actual FFI call. It runs detached on a
    /// background priority and reports the new credit balance on
    /// success or rethrows on failure. The controller flips `phase`
    /// to `.completed(balance)` / `.failed(failure)` accordingly.
    func submit(
        resuming: AssetLockBuiltOutPoint? = nil,
        preSubmitConsumedOutpoints: Set<String>? = nil,
        body: @escaping () async throws -> UInt64?
    ) {
        guard phase.permitsSubmit(resuming: resuming) else { return }
        resumedLock = resuming
        self.preSubmitConsumedOutpoints = preSubmitConsumedOutpoints
        phase = .inFlight
        lastSubmittedAt = Date()
        task = Task { [weak self] in
            do {
                let newBalance = try await body()
                await MainActor.run {
                    self?.phase = .completed(newBalance: newBalance)
                }
            } catch {
                let failure = PaymentFailure(error)
                await MainActor.run {
                    self?.phase = .failed(failure)
                }
            }
        }
    }
}
