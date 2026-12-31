import SwiftUI
import SwiftDashSDK

/// Holds temporary state for state transitions — document pricing, purchase
/// eligibility, and the most recent purchase error. Injected as an
/// `@EnvironmentObject` so that transition flows can share state across views.
@MainActor
class TransitionState: ObservableObject {
    /// What the price of the document looked up offers a buyer; `nil` until
    /// one is found.
    @Published var documentOffer: DocumentPriceOffer?
    @Published var canPurchaseDocument: Bool = false
    @Published var documentPurchaseError: String?

    func reset() {
        documentOffer = nil
        canPurchaseDocument = false
        documentPurchaseError = nil
    }
}
