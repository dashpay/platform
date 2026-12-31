import Foundation
import SwiftDashSDK

/// What a fee share write returned: the state its proof shows.
enum FeeShareOutcome {
    case claim(ClaimedContractFees)
    case transfer(ContractFeeShareTransferState)
    case offer(ContractFeeShareOfferState)
    case purchase(ContractFeeSharePurchaseState)
}

/// The fee share request of one contract: the one being sent, who it is sent
/// as, and what the last one came to.
///
/// It is kept outside the screen, one for each ``ModerationScope``. The Fee
/// Shares screen can be left in several ways while a request is in flight
/// (Back, the edge swipe, pulling the contract's sheet down), and the request
/// goes on. The screen opened again shows it, and offers no second one until
/// it has ended. It lasts as long as the app's process.
@MainActor
final class FeeShareWrites: ObservableObject {
    /// The request being sent, `nil` when none is.
    @Published private(set) var sending: FeeShareRequest?
    /// The identity the last request was sent as, base58: another one may be
    /// picked while its outcome or failure is still shown.
    @Published private(set) var sentAs: String?
    @Published private(set) var outcome: FeeShareOutcome?
    @Published private(set) var errorText: String?
    /// How many requests ended: the screen reads its lists again after each.
    @Published private(set) var ended = 0

    private static var byScope: [ModerationScope: FeeShareWrites] = [:]

    /// The requests of the contract opened as `scope`, the same object each
    /// time the screen is opened.
    static func of(_ scope: ModerationScope) -> FeeShareWrites {
        if let writes = byScope[scope] { return writes }
        let writes = FeeShareWrites()
        byScope[scope] = writes
        return writes
    }

    /// Send `request` as `actorId` with `perform`, unless one is in flight.
    /// `failureText` is what the screen shows for an error.
    func send(
        _ request: FeeShareRequest,
        as actorId: String,
        failureText: @escaping @MainActor (Error) -> String,
        perform: @escaping @MainActor () async throws -> FeeShareOutcome
    ) {
        guard sending == nil else { return }
        sending = request
        sentAs = actorId
        errorText = nil
        outcome = nil
        // Holds this object, and not the screen, until the request has ended.
        Task {
            do {
                outcome = try await perform()
            } catch {
                errorText = failureText(error)
            }
            sending = nil
            ended += 1
        }
    }

    /// Show `text` for a request that could not be started.
    func refuse(_ text: String) {
        guard sending == nil else { return }
        sentAs = nil
        outcome = nil
        errorText = text
    }
}
