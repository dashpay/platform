import SwiftDashSDK
import SwiftUI

/// What the wallet last said of the latest contact requests between two
/// identities, and when it was asked. The wallet says which request is the
/// latest one, and whether another can follow it.
struct LatestRequestsRead: Equatable {
    private var pair: ContactRequestPair?
    private var answer: LatestContactRequests?
    /// `ContactRequestActivity.moment` when it was asked, nil after a read that
    /// failed.
    private var moment: Int?

    /// Keeps what the wallet answered about `pair`, nil when it could not be read.
    /// The answer before a read that failed still says how the requests went.
    mutating func record(_ answer: LatestContactRequests?, of pair: ContactRequestPair, askedAt moment: Int) {
        self.answer = answer ?? (self.pair == pair ? self.answer : nil)
        self.pair = pair
        self.moment = answer == nil ? nil : moment
    }

    func isAsked(about pair: ContactRequestPair) -> Bool { self.pair == pair }

    /// Whether the last read of `pair` failed.
    func hasFailed(for pair: ContactRequestPair) -> Bool { isAsked(about: pair) && moment == nil }

    /// The last answer, which may be from before the last attempt.
    func last(of pair: ContactRequestPair) -> LatestContactRequests? { isAsked(about: pair) ? answer : nil }

    /// Whether the contact's page has a section for a rotation: this identity's
    /// latest request went through a key exchange, or the wallet could not say yet
    /// how the one it sent went. The section then says that.
    func showsRotationSection(of pair: ContactRequestPair, hasSentRequest: Bool) -> Bool {
        last(of: pair)?.isSentThroughKeyExchange ?? (hasSentRequest && hasFailed(for: pair))
    }

    /// The answer while it still holds, nil where the wallet could not say, or where
    /// since it was asked an attempt for `pair` began or ended, or the requests were
    /// read again.
    @MainActor
    func current(of pair: ContactRequestPair, _ activity: ContactRequestActivity) -> LatestContactRequests? {
        guard let moment, activity.isCurrent(for: pair, askedAt: moment) else { return nil }
        return last(of: pair)
    }
}

extension LatestContactRequests {
    /// Whether this identity's latest request went through a key exchange. Only
    /// such a one can be followed by a rotation.
    var isSentThroughKeyExchange: Bool { sent == .throughKeyExchange }
}

/// How the latest requests between `pair` went, as the wallet has read them. Nil
/// when it could not say. Whoever uses the answer hands it on for what the last
/// rotation was told (`ContactRequestActivity.acceptAnswer`).
@MainActor
func latestContactRequests(
    _ walletManager: PlatformWalletManager, walletId: Data?, of pair: ContactRequestPair
) async -> LatestContactRequests? {
    guard let walletId else { return nil }
    do {
        return try await walletManager.latestContactRequests(
            walletId: walletId, identityId: pair.identityId, contactId: pair.contactId)
    } catch {
        // Also an answer this app does not know: never "possible"
        SDKLogger.error("The wallet did not say how the latest contact requests went: \(error)")
        return nil
    }
}

/// Asks the wallet about `pair` when it is set, whenever `reads` changes, and once
/// the requests were read again. A later question replaces one that still runs, whose
/// answer then counts for nothing.
private struct LatestRequestsReader: ViewModifier {
    private struct Question: Equatable {
        let pair: ContactRequestPair?
        let reads: Int
        let check: Int?
    }

    @ObservedObject private var activity = ContactRequestActivity.shared

    @EnvironmentObject private var walletManager: PlatformWalletManager
    let walletId: Data?
    let pair: ContactRequestPair?
    let reads: Int
    @Binding var read: LatestRequestsRead

    func body(content: Content) -> some View {
        let check = pair.flatMap(activity.lastCheck(of:))
        return content.task(id: Question(pair: pair, reads: reads, check: check)) {
            guard let pair else { return }
            let moment = activity.moment
            let answer = await latestContactRequests(walletManager, walletId: walletId, of: pair)
            guard !Task.isCancelled else { return }
            read.record(answer, of: pair, askedAt: moment)
            if let answer { activity.acceptAnswer(answer, of: pair, askedAt: moment) }
        }
    }
}

extension View {
    func readsLatestRequests(
        of pair: ContactRequestPair?, walletId: Data?, reads: Int, into read: Binding<LatestRequestsRead>
    ) -> some View {
        modifier(LatestRequestsReader(walletId: walletId, pair: pair, reads: reads, read: read))
    }
}
