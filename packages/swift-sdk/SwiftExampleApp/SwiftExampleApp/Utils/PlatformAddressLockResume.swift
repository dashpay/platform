import Foundation
import SwiftDashSDK

/// The read of the payees a Platform-address lock recorded. A failed read is
/// its own state, so it is never shown as a payment without payees nor as a
/// load that never ends.
enum RecordedPayeesLoad {
    case loading
    case loaded([PlatformAddressDestinationFunding])
    case failed(String)

    /// What a finished `assetLockPlatformAddressRecipients` read leads to. The
    /// form reads them only for a payment to someone else, so none is a
    /// failure too.
    init(_ read: Result<[PlatformAddressDestinationFunding]?, Error>) {
        switch read {
        case .success(let payees?) where !payees.isEmpty: self = .loaded(payees)
        case .success: self = .failed("The lock does not record them, so it cannot be finished here.")
        case .failure(let error): self = .failed(error.localizedDescription)
        }
    }

    /// The payees on screen, `nil` while there are none.
    var payees: [PlatformAddressDestinationFunding]? {
        if case .loaded(let payees) = self { return payees }
        return nil
    }
}

/// What the resume form's button starts for a tracked Platform-address lock.
/// The form shows the button and acts on the tap from this one value.
///
/// Whom a lock may pay is Rust's rule: it refuses to resume a lock that
/// recorded its payees to anyone else. This only picks the call to make, and
/// what the user has to have seen or confirmed first.
enum PlatformAddressLockResume: Equatable {
    /// Pay the recorded payees, which are on screen. Needs no account or
    /// address of this wallet: Rust finds the recorded remainder's account.
    case payRecordedPayees
    /// Take back a payment the network can no longer make. `confirmed` is the
    /// list that was on screen when the user confirmed that these payees will
    /// not be paid, and the list the refund sends; Rust checks it against the
    /// lock and picks the address it credits.
    case takeBack(confirmed: [PlatformAddressDestinationFunding])
    /// Credit the lock to the address of this wallet the form picked.
    case creditOwnAddress

    /// `nil` while something is missing.
    ///
    /// A lock that records no payees may still be a payment to someone else,
    /// tracked before payees were recorded or rebuilt from the chain, and
    /// neither the wallet nor the app can tell. So it is credited to this
    /// wallet only once the user said it was not one (`confirmedOwn`).
    ///
    /// A payment is taken back only when Rust answered that it can no longer
    /// be made, and then never finished. While that is being checked, or could
    /// not be, it may still be finished: one that can no longer be made is
    /// refused, by the wallet or, once sent, by Platform.
    init?(
        lock: String,
        recordsPayees: Bool,
        payees: RecordedPayeesLoad,
        payability: PaymentPayability,
        refundConfirmation: RefundConfirmation?,
        confirmedOwn: Bool,
        hasOwnRecipient: Bool
    ) {
        if recordsPayees {
            guard let shown = payees.payees else { return nil }
            switch payability {
            case .checking, .payable, .checkFailed:
                self = .payRecordedPayees
            case .unpayable:
                guard let refundConfirmation,
                      refundConfirmation == RefundConfirmation(lock: lock, payees: shown) else { return nil }
                self = .takeBack(confirmed: refundConfirmation.payees)
            }
        } else {
            guard confirmedOwn, hasOwnRecipient else { return nil }
            self = .creditOwnAddress
        }
    }
}
