import Foundation
import SwiftDashSDK

/// Why a registration may not start on the identity slot `identityIndex`:
/// the slot keeps an earlier registration's `failure`, whose class refuses
/// it (`RegistrationCoordinator.holdAgainst`). A form reads it before it
/// submits, because `startRegistration` only hands the earlier attempt back,
/// and its failure would show as if the new attempt had failed
/// (← Kotlin `RegistrationHold`).
///
/// Resuming a lock is refused even when it may be the unconfirmed
/// registration's own: Rust names no lock for a payment that may have left,
/// so the app cannot tell. Platform takes one lock only once, but another
/// lock resumed on a slot whose keys did land pays a penalty.
struct RegistrationHold: Equatable {
    let identityIndex: UInt32
    let failure: PaymentFailure

    /// What holds the slot and what the user does about it, then the earlier
    /// failure's detail.
    var message: String {
        let explanation: String
        if let heldLock = failure.heldLock {
            explanation = "Identity slot #\(identityIndex) holds asset lock \(heldLock.outPointHex) from an "
                + "earlier registration. Resume that lock to finish it; nothing else can start on this slot."
        } else {
            explanation = "Identity slot #\(identityIndex) holds an earlier registration that may have gone "
                + "through, so nothing new was sent for it. Wait for the wallet to sync, then check the "
                + "transaction history and your identities. If the identity was not created, release the "
                + "earlier registration and tap Create Identity again. Resuming an asset lock builds no "
                + "new payment."
        }
        return "\(explanation) Earlier result: \(failure.detail)"
    }
}
