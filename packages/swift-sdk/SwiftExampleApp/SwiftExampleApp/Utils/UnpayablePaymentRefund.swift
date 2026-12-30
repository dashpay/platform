import Foundation
import SwiftDashSDK

/// Whether a payment to someone else can still be made, as Rust answers for
/// its lock (`externalFundingIsUnpayable`). Rust asks the network; the app
/// decides nothing about address types or protocol versions.
enum PaymentPayability: Equatable {
    case checking
    case payable
    /// The network no longer credits a recorded address, so the lock may go
    /// back to this wallet.
    case unpayable
    /// No answer. It never reads as `unpayable`: a payment that can still be
    /// made is not taken back.
    case checkFailed(String)

    init(_ isUnpayable: Result<Bool, Error>) {
        switch isUnpayable {
        case .success(let isUnpayable): self = isUnpayable ? .unpayable : .payable
        case .failure(let error): self = .checkFailed(PlatformRefusalText.detail(for: error))
        }
    }
}

/// The user's word that the payees shown for one lock will not be paid. It
/// holds the list that was on screen, which is the list the refund sends, and
/// counts for no other lock and no other list.
struct RefundConfirmation: Equatable {
    let lock: String
    let payees: [PlatformAddressDestinationFunding]
}

/// What an attempt to use an asset lock on a Platform address is, and how
/// every screen names it. Taking the money of a payment back is neither a
/// payment nor a top-up.
enum AddressFundingAttempt: Equatable {
    case topUp
    case paymentToSomeoneElse
    case refund

    var screenTitle: String {
        switch self {
        case .topUp: return "Top Up Platform Address"
        case .paymentToSomeoneElse: return "Payment to Someone Else"
        case .refund: return "Take the Money Back"
        }
    }

    var progressHeader: String {
        switch self {
        case .topUp: return "Top Up Progress"
        case .paymentToSomeoneElse: return "Payment Progress"
        case .refund: return "Money Back Progress"
        }
    }

    /// The step on Platform, once the lock is final on Core.
    var platformStepTitle: String {
        switch self {
        case .topUp: return "Funding platform address"
        case .paymentToSomeoneElse: return "Paying the recorded recipients"
        case .refund: return "Returning the money to this wallet"
        }
    }

    var completedTitle: String {
        switch self {
        case .topUp: return "Address funded"
        case .paymentToSomeoneElse: return "Payment completed"
        case .refund: return "Money returned to this wallet"
        }
    }

    var completedNote: String? {
        switch self {
        case .topUp, .paymentToSomeoneElse: return nil
        case .refund:
            return "The recipients were not paid. The locked amount, less the network fee, is on a "
                + "post-quantum address of this wallet; see Post-Quantum Addresses for the balance."
        }
    }

    var runningLabel: String {
        switch self {
        case .topUp: return "Topping up…"
        case .paymentToSomeoneElse: return "Paying…"
        case .refund: return "Taking back…"
        }
    }

    var completedLabel: String {
        switch self {
        case .topUp, .paymentToSomeoneElse: return "Done"
        case .refund: return "Returned"
        }
    }
}

/// How the app presents a refund that failed. `PaymentFailure` words a failed
/// payment, which must not run again once it may have left; a refund may,
/// because Platform takes a lock once: running it again gives the money back at
/// most once, and pays nobody. So every failure offers Try Again.
enum RefundFailure: Equatable {
    /// This attempt sent nothing to Platform. That says nothing about an
    /// earlier attempt, so the text does not say where the money is.
    case notSent(detail: String)
    /// The refund may have gone through.
    case unknown(detail: String)
    /// The lock was reported as used: by the payment after all, or by an
    /// earlier refund whose result was lost. That can be the unproved word of
    /// one node, after which Rust keeps the lock, so it ends nothing.
    case lockUsed

    /// Reads Rust's payment class, as `PaymentFailure` does, except for the
    /// error that has its own explanation.
    init(_ error: Error) {
        let detail = PlatformRefusalText.detail(for: error)
        if case .assetLockAlreadyConsumed? = error as? PlatformWalletError {
            self = .lockUsed
            return
        }
        if error is RefundPreparationError {
            self = .notSent(detail: detail)
            return
        }
        switch PaymentFailure.paymentClass(of: error)?.delivery {
        case .notSent?, .lockHeld?: self = .notSent(detail: detail)
        case .maybeSent?, nil: self = .unknown(detail: detail)
        }
    }

    var title: String {
        switch self {
        case .notSent: return "Nothing was sent"
        case .unknown: return "Not confirmed"
        case .lockUsed: return "Lock reported as used"
        }
    }

    var mark: FailureMark {
        switch self {
        case .notSent: return .failed
        case .unknown, .lockUsed: return .unsettled
        }
    }

    var message: String {
        switch self {
        case .notSent(let detail):
            return "This attempt sent nothing to Platform, so it returned no money. \(detail)"
        case .unknown(let detail):
            return "The money may have been returned already. Trying again is safe: the money is never "
                + "returned twice. \(detail)"
        case .lockUsed:
            return "Platform reported this asset lock as already used. The recipients may have been paid after "
                + "all, or the money may have been returned already. Check this wallet's Post-Quantum Addresses "
                + "for it. If it is not there, you can try again: the money is never returned twice."
        }
    }

    /// The footer of the failed progress screen. After an unknown outcome the
    /// entry stays until another try settles it: Rust may still have to store
    /// the record of a refund that went through, which only the same call does.
    func progressFooter(isDismissible: Bool) -> String {
        switch self {
        case .notSent where isDismissible:
            return "Try again, or tap Dismiss to clear this entry. The lock stays listed."
        case .notSent: return "Try again to take the money back."
        case .unknown: return "Try again to find out whether the money was returned."
        case .lockUsed:
            return "Try again, or tap Dismiss to clear this entry. If the wallet still lists the lock, you can "
                + "open it again."
        }
    }
}

/// The refund could not be prepared, and nothing was sent: the wallet was not
/// found, or the refund was refused before it was sent after its addresses could
/// not be derived.
struct RefundPreparationError: LocalizedError {
    let underlying: Error

    var errorDescription: String? {
        "Couldn't get a post-quantum address of this wallet ready: \(underlying.localizedDescription)"
    }
}

/// The calls of one refund, in order.
enum UnpayablePaymentRefund {
    /// `Wallet` is `ManagedPlatformAddressWallet` in the app; tests stand
    /// another type in for it. It is looked up on every run: a second try can
    /// come after the SDK was rebuilt.
    ///
    /// A refund credits an unused post-quantum address, so the ones the wallet
    /// should hold and does not are derived first. When none is missing, that
    /// reads no mnemonic and changes nothing.
    ///
    /// A failure to derive them does not keep the refund from being asked for:
    /// the wallet may hold an unused address already, and a refund that went
    /// through and could not be stored needs none, as the same call then only
    /// stores its record. The failure is reported when the refund is refused
    /// with nothing sent, as the cause the user can act on. When the refund may
    /// have gone through, its own error is reported, which says so.
    @MainActor
    static func run<Wallet>(
        findWallet: () throws -> Wallet,
        deriveAddresses: (Wallet) async throws -> Void,
        refund: (Wallet) async throws -> Void
    ) async throws {
        let wallet: Wallet
        do {
            wallet = try findWallet()
        } catch {
            throw RefundPreparationError(underlying: error)
        }
        var derivationFailure: Error?
        do {
            try await deriveAddresses(wallet)
        } catch {
            derivationFailure = error
        }
        do {
            try await refund(wallet)
        } catch {
            guard let derivationFailure, case .notSent = RefundFailure(error) else { throw error }
            throw RefundPreparationError(underlying: derivationFailure)
        }
    }
}
