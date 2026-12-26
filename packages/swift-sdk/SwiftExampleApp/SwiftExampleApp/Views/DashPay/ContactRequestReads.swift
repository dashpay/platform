import Combine
import SwiftUI
import SwiftDashSDK

/// How far the contact requests of each identity were read since the app
/// started. The private ones are read only when a list is refreshed, and the
/// first read takes a while, so an empty list alone does not say that there are
/// none. Not state of a view: a read goes on when its screen is left.
@MainActor
final class ContactRequestReads: ObservableObject {
    static let shared = ContactRequestReads()

    enum State: Equatable {
        case notRead
        case reading
        /// The last read left some, or failed; the text says why.
        case incomplete(String)
        /// The last read went to the end. Only then does an empty list mean
        /// that there is nothing.
        case complete

        /// What a list says of it. One with rows does not mention that nothing
        /// was read yet.
        func text(isListEmpty: Bool) -> String? {
            switch self {
            case .notRead:
                return isListEmpty
                    ? "Not read yet. Private contact requests are read when this list is refreshed, and "
                        + "that has not happened since the app was started."
                    : nil
            case .reading:
                return "Reading contact requests. The first time can take a minute."
            case .incomplete(let reason):
                return reason
            case .complete:
                return nil
            }
        }

        /// The control to read, nil where there is none to offer.
        func control(isListEmpty: Bool) -> String? {
            switch self {
            case .notRead: return isListEmpty ? "Read now" : nil
            case .incomplete: return "Read again"
            case .reading, .complete: return nil
            }
        }
    }

    private struct Reads {
        var running = 0
        var last = State.notRead
    }

    /// By the identity's stored row: one that was deleted and restored has a new
    /// row, and nothing was read for it.
    @Published private var reads: [AnyHashable: Reads] = [:]

    func state(of identity: AnyHashable) -> State {
        guard let read = reads[identity] else { return .notRead }
        return read.running > 0 ? .reading : read.last
    }

    /// Runs `read`, which gives why some requests may be missing after it, nil
    /// when none are.
    func read(for identities: Set<AnyHashable>, _ read: () async -> String?) async {
        for identity in identities { reads[identity, default: Reads()].running += 1 }
        let missing = await read()
        for identity in identities {
            reads[identity, default: Reads(running: 1)].running -= 1
            reads[identity]?.last = missing.map(State.incomplete) ?? .complete
        }
    }
}

/// Reads what Requests and Contacts show, for every identity of `identity`'s
/// wallet: the DashPay sync first, as it settles a public request awaiting its
/// outcome, then both private stores.
@MainActor
func refreshContactRequests(of identity: PersistentIdentity, walletManager: PlatformWalletManager) async {
    let walletId = identity.wallet?.walletId
    let identities = (identity.wallet?.identities ?? []) + [identity]
    await ContactRequestReads.shared.read(for: Set(identities.map { $0.persistentModelID })) {
        await attachOrStartSync(walletManager)
        guard let wallet = walletId.flatMap({ walletManager.wallet(for: $0) }) else {
            return "No wallet is loaded for this identity, so its private contact requests cannot be read."
        }
        return await syncAllPrivateContactRequests(wallet)
    }
}

/// Says at the top of a list that its requests are being read, or that some may
/// be missing and why, with the control to read them.
struct ContactRequestReadSection: View {
    let state: ContactRequestReads.State
    let isListEmpty: Bool
    let onRead: () -> Void

    var body: some View {
        if let text = state.text(isListEmpty: isListEmpty) {
            Section {
                HStack(spacing: 10) {
                    if state == .reading { ProgressView() }
                    Text(text)
                        .font(.caption)
                        .foregroundColor(state == .reading ? .secondary : .orange)
                        .accessibilityIdentifier(identifier)
                }
                if let control = state.control(isListEmpty: isListEmpty) {
                    Button(control, action: onRead)
                        .font(.caption)
                        .accessibilityIdentifier("dashpay.requests.read")
                }
            }
        }
    }

    private var identifier: String {
        switch state {
        case .reading: return "dashpay.requests.reading"
        case .notRead: return "dashpay.requests.notRead"
        case .incomplete, .complete: return "dashpay.requests.privateRefreshNotice"
        }
    }
}
