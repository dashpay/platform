import SwiftUI

/// Lets the user have the wallet look again at a first request, or a reply,
/// that a contact is held for because it may have been sent through a key
/// exchange (`PrivateRepliesPendingSnapshot.offersKeyExchangeRetry`). It runs
/// the same first send, or the same accept, and Rust decides: it refuses while
/// the earlier payment may still land, finds the request if it did, and pays
/// only once it cannot land any more. The app ends no hold and judges nothing
/// here. Never for a rotation, which pays again when it is repeated.
struct HeldRequestRetryButton: View {
    let identifier: String
    let onConfirm: () -> Void

    @State private var confirming = false

    static let explanation = "The wallet checks the earlier request again. If it arrived, nothing is "
        + "sent. While its payment may still go through, the wallet sends nothing either. Only if it "
        + "cannot go through any more does the wallet send the request and pay for it now. It never "
        + "pays twice for one request."

    var body: some View {
        Button("Ask the wallet again") { confirming = true }
            .accessibilityIdentifier(identifier)
            .confirmationDialog(
                Self.explanation, isPresented: $confirming, titleVisibility: .visible
            ) {
                Button("Check, and send if needed", action: onConfirm)
                    .accessibilityIdentifier("\(identifier).confirm")
            }
    }
}
